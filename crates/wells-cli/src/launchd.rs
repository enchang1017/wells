use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use wells_core::{
    BootoutOutcome, DEFAULT_LAUNCHCTL_PATH, LAUNCHD_LABEL, Launchctl, LaunchdEnv, RuntimePaths,
    bootout_args, bootstrap_args, current_uid, default_plist_path, gui_domain,
    install_launch_agent, render_plist, uninstall_launch_agent,
};

fn resolve_plist_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    match explicit {
        Some(path) => Ok(path),
        None => default_plist_path().map_err(|err| err.to_string()),
    }
}

fn launchctl_command_line(launchctl: &Launchctl, args: &[String]) -> String {
    let program = launchctl.program().to_string_lossy();
    let name = if program == DEFAULT_LAUNCHCTL_PATH {
        "launchctl".into()
    } else {
        program
    };
    format!("{name} {}", args.join(" "))
}

fn print_json(payload: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(payload).expect("launchd JSON serialization")
    );
}

fn fail(context: &str, err: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {context}: {err}");
    ExitCode::FAILURE
}

struct InstallPlan {
    launchctl: Launchctl,
    uid: u32,
    plist_path: PathBuf,
    plist_xml: String,
    commands: Vec<String>,
}

fn build_install_plan(
    paths: &RuntimePaths,
    plist_path: Option<PathBuf>,
) -> Result<InstallPlan, String> {
    let plist_path = resolve_plist_path(plist_path)?;
    let exe_path = std::env::current_exe()
        .map_err(|err| format!("failed to locate current `wells` executable: {err}"))?;
    let launchctl = Launchctl::from_env();
    let uid = current_uid();
    let commands = vec![
        launchctl_command_line(&launchctl, &bootout_args(uid)),
        launchctl_command_line(&launchctl, &bootstrap_args(uid, &plist_path)),
    ];
    Ok(InstallPlan {
        plist_xml: render_plist(&exe_path, paths, &LaunchdEnv::capture()),
        launchctl,
        uid,
        plist_path,
        commands,
    })
}

fn install_payload(plan: &InstallPlan, dry_run: bool) -> Value {
    json!({
        "action": "install",
        "label": LAUNCHD_LABEL,
        "domain": gui_domain(plan.uid),
        "plist_path": plan.plist_path.to_string_lossy(),
        "dry_run": dry_run,
        "commands": plan.commands,
    })
}

/// Handles `wells server install-launchd`.
pub fn handle_install_launchd(
    paths: &RuntimePaths,
    plist_path: Option<PathBuf>,
    dry_run: bool,
    as_json: bool,
) -> ExitCode {
    let plan = match build_install_plan(paths, plist_path) {
        Ok(plan) => plan,
        Err(err) => return fail("cannot install LaunchAgent", err),
    };
    if dry_run {
        print_install_dry_run(&plan, as_json);
        return ExitCode::SUCCESS;
    }
    let report = match install_launch_agent(
        &plan.launchctl,
        plan.uid,
        &plan.plist_path,
        &plan.plist_xml,
        &paths.log_dir,
    ) {
        Ok(report) => report,
        Err(err) => return fail("failed to install LaunchAgent", err),
    };
    let replaced = report.previous == BootoutOutcome::Unloaded;
    if as_json {
        let mut payload = install_payload(&plan, false);
        payload["replaced_existing"] = json!(replaced);
        print_json(&payload);
    } else {
        print_install_summary(&plan, paths, replaced);
    }
    ExitCode::SUCCESS
}

fn print_install_dry_run(plan: &InstallPlan, as_json: bool) {
    if as_json {
        let mut payload = install_payload(plan, true);
        payload["plist"] = json!(plan.plist_xml);
        print_json(&payload);
        return;
    }
    print!("{}", plan.plist_xml);
    eprintln!(
        "dry run: would write {} and run: {}",
        plan.plist_path.display(),
        plan.commands.join(" && ")
    );
}

fn print_install_summary(plan: &InstallPlan, paths: &RuntimePaths, replaced: bool) {
    let verb = if replaced { "Reinstalled" } else { "Installed" };
    println!("{verb} LaunchAgent {LAUNCHD_LABEL}");
    println!("  plist:  {}", plan.plist_path.display());
    println!("  domain: {}", gui_domain(plan.uid));
    println!("  log:    {}", paths.daemon_log_path().display());
}

fn uninstall_payload(plist_path: &Path, uid: u32, commands: &[String], dry_run: bool) -> Value {
    json!({
        "action": "uninstall",
        "label": LAUNCHD_LABEL,
        "domain": gui_domain(uid),
        "plist_path": plist_path.to_string_lossy(),
        "dry_run": dry_run,
        "commands": commands,
    })
}

/// Handles `wells server uninstall-launchd`.
pub fn handle_uninstall_launchd(
    plist_path: Option<PathBuf>,
    dry_run: bool,
    as_json: bool,
) -> ExitCode {
    let plist_path = match resolve_plist_path(plist_path) {
        Ok(path) => path,
        Err(err) => return fail("cannot uninstall LaunchAgent", err),
    };
    let launchctl = Launchctl::from_env();
    let uid = current_uid();
    let commands = vec![launchctl_command_line(&launchctl, &bootout_args(uid))];
    if dry_run {
        print_uninstall_dry_run(&plist_path, uid, &commands, as_json);
        return ExitCode::SUCCESS;
    }
    let report = match uninstall_launch_agent(&launchctl, uid, &plist_path) {
        Ok(report) => report,
        Err(err) => return fail("failed to uninstall LaunchAgent", err),
    };
    let was_loaded = report.bootout == BootoutOutcome::Unloaded;
    if as_json {
        let mut payload = uninstall_payload(&plist_path, uid, &commands, false);
        payload["was_loaded"] = json!(was_loaded);
        payload["plist_removed"] = json!(report.plist_removed);
        print_json(&payload);
    } else {
        print_uninstall_summary(&plist_path, was_loaded, report.plist_removed);
    }
    ExitCode::SUCCESS
}

fn print_uninstall_dry_run(plist_path: &Path, uid: u32, commands: &[String], as_json: bool) {
    if as_json {
        print_json(&uninstall_payload(plist_path, uid, commands, true));
        return;
    }
    println!(
        "dry run: would run `{}` and remove {}",
        commands.join(" && "),
        plist_path.display()
    );
}

fn print_uninstall_summary(plist_path: &Path, was_loaded: bool, plist_removed: bool) {
    let service = if was_loaded {
        "unloaded"
    } else {
        "was not loaded"
    };
    let plist = if plist_removed {
        "removed"
    } else {
        "not present"
    };
    println!("Uninstalled LaunchAgent {LAUNCHD_LABEL} (service {service})");
    println!("  plist:  {} ({plist})", plist_path.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_uses_short_name_for_system_launchctl() {
        let launchctl = Launchctl::with_program(DEFAULT_LAUNCHCTL_PATH);
        assert_eq!(
            launchctl_command_line(&launchctl, &bootout_args(501)),
            "launchctl bootout gui/501/dev.wells.daemon"
        );
    }

    #[test]
    fn command_line_shows_overridden_program_path() {
        let launchctl = Launchctl::with_program("/tmp/stub/launchctl");
        assert_eq!(
            launchctl_command_line(&launchctl, &bootstrap_args(7, Path::new("/p.plist"))),
            "/tmp/stub/launchctl bootstrap gui/7 /p.plist"
        );
    }

    #[test]
    fn explicit_plist_path_wins_over_default() {
        let explicit = PathBuf::from("/tmp/custom.plist");
        assert_eq!(
            resolve_plist_path(Some(explicit.clone())).expect("explicit path"),
            explicit
        );
    }
}

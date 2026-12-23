//! `wells machine install` and the built-in `wells machine upgrade` path (F79, ADR-0057).

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;
use wells_core::remote_install::{
    INSTALL_DESTINATION, InstallError, InstallMode, InstallOptions, InstallStep, LocalBinary,
    inspect_local_binary, install_and_verify,
};
use wells_core::{
    CompatibilityStatus, MachineConfig, MachineRegistry, RuntimePaths, check_machine_compatibility,
    machines_registry_path,
};

pub struct InstallRequest {
    pub alias: String,
    pub yes: bool,
    pub dry_run: bool,
    pub as_json: bool,
}

pub struct BuiltinUpgrade<'a> {
    pub config: &'a MachineConfig,
    pub dry_run: bool,
    pub force: bool,
    pub timeout: Duration,
    pub as_json: bool,
}

fn load_config(paths: &RuntimePaths, alias: &str) -> Result<MachineConfig, String> {
    let registry =
        MachineRegistry::load(&machines_registry_path(paths)).map_err(|e| e.to_string())?;
    registry.get(alias).cloned().ok_or_else(|| {
        format!("machine {alias:?} not found (register it with `wells machine add`)")
    })
}

fn local_binary() -> Result<(PathBuf, LocalBinary), InstallError> {
    let exe = std::env::current_exe()
        .map_err(|err| InstallError::LocalBinary(format!("cannot locate wells: {err}")))?;
    let binary = inspect_local_binary(&exe)?;
    Ok((exe, binary))
}

fn fail(as_json: bool, alias: &str, err: &InstallError) -> ExitCode {
    if as_json {
        println!(
            "{}",
            json!({ "alias": alias, "error_kind": err.kind(), "message": err.message() })
        );
    } else {
        eprintln!("error: {}", err.message());
    }
    ExitCode::FAILURE
}

fn confirm(config: &MachineConfig, binary: &LocalBinary, mode: InstallMode) -> Result<(), String> {
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "refusing to install on {} without confirmation; pass --yes",
            config.alias
        ));
    }
    let restart = match mode {
        InstallMode::Restart => " and restart Wells there",
        InstallMode::Start => "",
    };
    eprint!(
        "Install Wells {} on {} ({}) at {INSTALL_DESTINATION}{restart}? [y/N] ",
        binary.version, config.alias, config.host
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|err| err.to_string())?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err("install cancelled".to_owned())
    }
}

fn print_plan(config: &MachineConfig, binary: &LocalBinary, mode: InstallMode, as_json: bool) {
    let plan = json!({
        "alias": config.alias,
        "host": config.host,
        "version": binary.version,
        "source": binary.path,
        "sha256": binary.sha256,
        "size": binary.size,
        "destination": INSTALL_DESTINATION,
        "mode": mode,
        "dry_run": true,
    });
    if as_json {
        println!("{plan:#}");
    } else {
        println!(
            "dry-run: would copy {} ({} bytes, sha256 {}) to {} on {} ({}) and {} Wells there",
            binary.path.display(),
            binary.size,
            binary.sha256,
            INSTALL_DESTINATION,
            config.alias,
            config.host,
            mode.token()
        );
    }
}

async fn run_install(
    paths: &RuntimePaths,
    config: &MachineConfig,
    exe: PathBuf,
    binary: &LocalBinary,
    mode: InstallMode,
    as_json: bool,
    cancel: watch::Receiver<bool>,
) -> ExitCode {
    let progress = |step: InstallStep| eprintln!("{}", step.label());
    let options = InstallOptions::new(mode);
    let result = install_and_verify(
        Some(&exe),
        paths,
        config,
        binary,
        &options,
        &progress,
        cancel,
    )
    .await;
    let report = match result {
        Ok(report) => report,
        Err(err) => return fail(as_json, &config.alias, &err),
    };
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("install JSON")
        );
    } else {
        println!("{}", report.message);
    }
    if report.verified {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub async fn handle_machine_install(paths: RuntimePaths, request: InstallRequest) -> ExitCode {
    let config = match load_config(&paths, &request.alias) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (exe, binary) = match local_binary() {
        Ok(found) => found,
        Err(err) => return fail(request.as_json, &config.alias, &err),
    };
    if request.dry_run {
        print_plan(&config, &binary, InstallMode::Start, request.as_json);
        return ExitCode::SUCCESS;
    }
    if !request.yes
        && let Err(reason) = confirm(&config, &binary, InstallMode::Start)
    {
        eprintln!("error: {reason}");
        return ExitCode::FAILURE;
    }
    let cancel = crate::machine::spawn_signal_cancel_channel();
    run_install(
        &paths,
        &config,
        exe,
        &binary,
        InstallMode::Start,
        request.as_json,
        cancel,
    )
    .await
}

fn print_upgrade_skip(alias: &str, outcome: &str, message: &str, as_json: bool) {
    if as_json {
        println!(
            "{:#}",
            json!({ "alias": alias, "outcome": outcome, "message": message })
        );
    } else {
        println!("upgrade {alias} [{outcome}]: {message}");
    }
}

pub async fn handle_builtin_upgrade(
    paths: RuntimePaths,
    upgrade: BuiltinUpgrade<'_>,
    cancel: watch::Receiver<bool>,
) -> ExitCode {
    let config = upgrade.config;
    let (exe, binary) = match local_binary() {
        Ok(found) => found,
        Err(err) => return fail(upgrade.as_json, &config.alias, &err),
    };
    if upgrade.dry_run {
        print_plan(config, &binary, InstallMode::Restart, upgrade.as_json);
        return ExitCode::SUCCESS;
    }
    let before =
        check_machine_compatibility(Some(&exe), &paths, config, upgrade.timeout, cancel.clone())
            .await;
    let before = match before {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let skip = match before.status {
        CompatibilityStatus::HostKeyChanged => Some(("refused_host_key_changed", false)),
        CompatibilityStatus::Unreachable => Some(("unreachable", false)),
        CompatibilityStatus::Compatible if !upgrade.force => Some(("already_compatible", true)),
        _ => None,
    };
    if let Some((outcome, ok)) = skip {
        print_upgrade_skip(&config.alias, outcome, &before.message, upgrade.as_json);
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    run_install(
        &paths,
        config,
        exe,
        &binary,
        InstallMode::Restart,
        upgrade.as_json,
        cancel,
    )
    .await
}

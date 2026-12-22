//! `wells update` (F50): policy, check, apply, background run, rollback and status.
//!
//! Never stops the daemon or a session. Background network checks need `--network on`
//! (the default); a check or apply run by the user may always contact the feed.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use wells_core::distribution::{Trigger, UpdateMode};
use wells_core::update::{
    InstallStatus, UpdateEnv, UpdateOutcome, UpdateRequest, UpdateSettings, install_status,
    load_update_settings, parse_feed, rollback, run_update, save_update_settings,
};
use wells_core::{DEFAULT_RPC_TIMEOUT, RuntimePaths, probe_daemon};
use wells_protocol::ServerStatusResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModeArg {
    Manual,
    Notify,
    Automatic,
}

impl From<ModeArg> for UpdateMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Manual => Self::Manual,
            ModeArg::Notify => Self::Notify,
            ModeArg::Automatic => Self::Automatic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Switch {
    On,
    Off,
}

#[derive(Debug, Subcommand)]
pub enum UpdateCommand {
    /// Show installed app, CLI and daemon builds, the policy, rollback copy and last check.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Show or change the update policy (stored in update.json in the Wells config dir).
    Policy {
        /// manual: never checks in the background; notify (default): check and announce;
        /// automatic: check and install a verified publisher's release when no session runs.
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// Allow background update checks over the network (on by default). Checks you run
        /// yourself may always contact the feed.
        #[arg(long, value_enum)]
        network: Option<Switch>,
        /// Feed: https:// URL (http only on loopback) or an absolute local directory/manifest.
        /// Without one, Wells uses the latest GitHub release.
        #[arg(long, conflicts_with = "no_feed")]
        feed: Option<String>,
        #[arg(long)]
        no_feed: bool,
        /// Standalone `wells` binary to replace together with the app.
        #[arg(long, conflicts_with = "no_cli_path")]
        cli_path: Option<PathBuf>,
        #[arg(long)]
        no_cli_path: bool,
        #[arg(long)]
        json: bool,
    },
    /// Look for a newer release without installing it.
    Check {
        /// Local package: a dist directory, a wells-update.json manifest, or a Wells.app.
        #[arg(long)]
        package: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Verify and install a newer release, keeping the current app for rollback.
    Apply {
        #[arg(long)]
        package: Option<PathBuf>,
        /// Also install a different build of the same version (e.g. a local rebuild).
        #[arg(long)]
        rebuild: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run the configured policy once, as the app does in the background.
    Auto {
        #[arg(long)]
        json: bool,
    },
    /// Swap the installed app (and paired CLI) with the kept previous copy.
    Rollback {
        #[arg(long)]
        json: bool,
    },
}

struct Ctx {
    env: UpdateEnv,
    settings: UpdateSettings,
    socket: PathBuf,
}

pub fn run_update_command(socket: Option<PathBuf>, action: UpdateCommand) -> ExitCode {
    let ctx = match load_ctx(socket.as_deref()) {
        Ok(ctx) => ctx,
        Err(err) => return fail(&err),
    };
    match action {
        UpdateCommand::Status { json } => run_status(&ctx, json),
        UpdateCommand::Policy {
            mode,
            network,
            feed,
            no_feed,
            cli_path,
            no_cli_path,
            json,
        } => {
            let feed = if no_feed { Some(None) } else { feed.map(Some) };
            let cli = if no_cli_path {
                Some(None)
            } else {
                cli_path.map(Some)
            };
            run_policy(
                ctx,
                PolicyEdit {
                    mode,
                    network,
                    feed,
                    cli,
                },
                json,
            )
        }
        UpdateCommand::Check { package, json } => {
            run_request(&ctx, Trigger::User, package, false, false, json)
        }
        UpdateCommand::Apply {
            package,
            rebuild,
            json,
        } => run_request(&ctx, Trigger::User, package, true, rebuild, json),
        UpdateCommand::Auto { json } => {
            run_request(&ctx, Trigger::Background, None, true, false, json)
        }
        UpdateCommand::Rollback { json } => run_rollback(&ctx, json),
    }
}

fn load_ctx(socket: Option<&Path>) -> Result<Ctx, String> {
    let paths = RuntimePaths::resolve(socket).map_err(|err| err.to_string())?;
    let env = UpdateEnv::from_process(paths.state_dir)?;
    let settings = load_update_settings(&env.config_dir)?;
    Ok(Ctx {
        env,
        settings,
        socket: paths.socket_path,
    })
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

fn print<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).expect("update JSON serialization")
        );
    } else {
        println!("{}", text());
    }
}

fn daemon_status(socket: &Path) -> Option<ServerStatusResult> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime
        .block_on(probe_daemon(socket, DEFAULT_RPC_TIMEOUT))
        .ok()
        .flatten()
}

struct PolicyEdit {
    mode: Option<ModeArg>,
    network: Option<Switch>,
    feed: Option<Option<String>>,
    cli: Option<Option<PathBuf>>,
}

fn run_policy(ctx: Ctx, edit: PolicyEdit, json: bool) -> ExitCode {
    let mut settings = ctx.settings.clone();
    let changed =
        edit.mode.is_some() || edit.network.is_some() || edit.feed.is_some() || edit.cli.is_some();
    if let Some(mode) = edit.mode {
        settings.mode = mode.into();
    }
    if let Some(network) = edit.network {
        settings.allow_network = network == Switch::On;
    }
    if let Some(feed) = edit.feed {
        match feed.as_deref().map(parse_feed).transpose() {
            Ok(_) => settings.feed = feed.map(|raw| raw.trim().to_owned()),
            Err(err) => return fail(&err),
        }
    }
    if let Some(cli) = edit.cli {
        settings.cli_path = cli;
    }
    if changed && let Err(err) = save_update_settings(&ctx.env.config_dir, &settings) {
        return fail(&err);
    }
    print(json, &policy_json(&settings), || policy_text(&settings));
    ExitCode::SUCCESS
}

fn policy_json(settings: &UpdateSettings) -> serde_json::Value {
    let mut value = json!(settings);
    value["effective_feed"] = json!(settings.effective_feed());
    value["default_feed"] = json!(settings.uses_default_feed());
    value["background_checks"] = json!(settings.background_checks());
    value
}

fn policy_text(settings: &UpdateSettings) -> String {
    let network = if settings.allow_network { "on" } else { "off" };
    let default = if settings.uses_default_feed() {
        " (default)"
    } else {
        ""
    };
    format!(
        "mode: {}\nbackground network checks: {network}\nfeed: {}{default}\ncli path: {}",
        settings.mode.id(),
        settings.effective_feed(),
        settings
            .cli_path
            .as_ref()
            .map_or_else(|| "(app only)".to_owned(), |p| p.display().to_string()),
    )
}

fn run_request(
    ctx: &Ctx,
    trigger: Trigger,
    package: Option<PathBuf>,
    install: bool,
    allow_rebuild: bool,
    json: bool,
) -> ExitCode {
    let sessions_live = daemon_status(&ctx.socket).is_some_and(|s| s.running_session_count > 0);
    let user_install = install && matches!(trigger, Trigger::User);
    let request = UpdateRequest {
        trigger,
        package,
        install,
        allow_rebuild,
        sessions_live,
    };
    match run_update(&ctx.env, &ctx.settings, &request) {
        Ok(outcome) => {
            print(json, &outcome, || outcome.message.clone());
            if user_install && outcome.plan == "apply" {
                print_skill_hint(json);
            }
            exit_for(&outcome)
        }
        Err(err) => fail(&err),
    }
}

fn print_skill_hint(json: bool) {
    let Some(hint) = crate::skill::wells_outdated_hint() else {
        return;
    };
    if json {
        eprintln!("{hint}");
    } else {
        println!("{hint}");
    }
}

fn exit_for(outcome: &UpdateOutcome) -> ExitCode {
    if outcome.plan == "refuse" || outcome.plan == "verify" {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_rollback(ctx: &Ctx, json: bool) -> ExitCode {
    match rollback(&ctx.env.tools, &ctx.env.target(&ctx.settings)) {
        Ok(report) => {
            print(json, &report, || {
                format!(
                    "Rolled back to Wells {} (was {}). Running sessions and the daemon were not touched.",
                    report.installed,
                    report.previous.as_deref().unwrap_or("not installed")
                )
            });
            ExitCode::SUCCESS
        }
        Err(err) => fail(&err),
    }
}

fn run_status(ctx: &Ctx, json: bool) -> ExitCode {
    let install = install_status(&ctx.env, &ctx.settings);
    let daemon = daemon_status(&ctx.socket);
    let value = json!({
        "policy": policy_json(&ctx.settings),
        "install": install,
        "daemon": daemon.as_ref().map(|s| json!({
            "binary_version": s.binary_version,
            "protocol_version": s.protocol_version,
            "running_session_count": s.running_session_count,
            "paired_with_cli": s.binary_version == install.cli_version,
        })),
    });
    print(json, &value, || status_text(ctx, &install, daemon.as_ref()));
    ExitCode::SUCCESS
}

fn status_text(ctx: &Ctx, install: &InstallStatus, daemon: Option<&ServerStatusResult>) -> String {
    let app = match (&install.app_version, &install.app_problem) {
        (Some(version), _) => version.clone(),
        (None, Some(problem)) => problem.clone(),
        (None, None) => "unknown".to_owned(),
    };
    let daemon = daemon.map_or_else(
        || "not running".to_owned(),
        |s| {
            let pair = if s.binary_version == install.cli_version {
                "paired"
            } else {
                "different build"
            };
            format!(
                "{} ({pair}, {} running session(s))",
                s.binary_version, s.running_session_count
            )
        },
    );
    let previous = install
        .previous
        .as_ref()
        .map_or_else(|| "none".to_owned(), |p| p.version.clone());
    let last = install
        .last_check
        .as_ref()
        .map_or_else(|| "never".to_owned(), |o| o.message.clone());
    format!(
        "cli: {}\napp: {app} ({})\ndaemon: {daemon}\nrollback copy: {previous}\nlast check: {last}\n{}",
        install.cli_version,
        install.app_path,
        policy_text(&ctx.settings)
    )
}

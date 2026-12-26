use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use wells_core::RuntimePaths;
use wells_core::discover::{
    DiscoverAgent, DiscoverDaemon, DiscoverReport, DiscoverSession, collect_discover_report,
};

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DiscoverArgs {
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

pub fn run(socket: Option<PathBuf>, args: DiscoverArgs) -> ExitCode {
    match collect(socket).and_then(|report| render(&report, args.json)) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn collect(socket: Option<PathBuf>) -> Result<DiscoverReport, String> {
    let paths = RuntimePaths::resolve(socket.as_deref()).map_err(|err| err.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;
    Ok(runtime.block_on(collect_discover_report(&paths)))
}

fn render(report: &DiscoverReport, json: bool) -> Result<String, String> {
    if json {
        return serde_json::to_string_pretty(report).map_err(|err| err.to_string());
    }
    Ok(summary_lines(report).join("\n"))
}

fn summary_lines(report: &DiscoverReport) -> Vec<String> {
    let caller = match &report.caller.session_id {
        Some(id) => format!("inside Wells session {id}"),
        None => "outside Wells".to_owned(),
    };
    let head = [
        format!(
            "cli        {} (protocol {}) {}",
            report.cli.version, report.protocol_version, report.cli.path
        ),
        format!("daemon     {}", daemon_text(&report.daemon)),
    ];
    let hint = report.daemon.hint.iter().map(|h| format!("           {h}"));
    let tail = [
        format!("state      {}", report.state_dir),
        format!("caller     {caller}"),
        format!("on PATH    {}", agent_names(&report.agents, true)),
        format!("not found  {}", agent_names(&report.agents, false)),
        format!("sessions   {}", report.sessions.len()),
    ];
    head.into_iter()
        .chain(hint)
        .chain(tail)
        .chain(report.sessions.iter().map(session_line))
        .collect()
}

fn daemon_text(daemon: &DiscoverDaemon) -> String {
    if !daemon.running {
        return format!("not running ({})", daemon.socket);
    }
    let version = daemon.version.as_deref().unwrap_or("unknown version");
    let suffix = if daemon.compatible == Some(false) {
        ", NOT compatible with this CLI"
    } else {
        ""
    };
    format!("running {version} ({}){suffix}", daemon.socket)
}

fn agent_names(agents: &[DiscoverAgent], on_path: bool) -> String {
    let names: Vec<&str> = agents
        .iter()
        .filter(|agent| agent.on_path == on_path)
        .map(|agent| agent.kind.as_str())
        .collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

fn session_line(session: &DiscoverSession) -> String {
    let owner = session
        .owner
        .as_ref()
        .map(|owner| format!("  owner {owner}"))
        .unwrap_or_default();
    format!(
        "  {:<6} {:<8} {}{owner}",
        session.address.as_deref().unwrap_or(&session.id),
        session.state,
        session.name.as_deref().unwrap_or("-"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_core::discover::{DiscoverCaller, DiscoverCli};

    fn agent(kind: &str, on_path: bool) -> DiscoverAgent {
        DiscoverAgent {
            kind: kind.to_owned(),
            binary: kind.to_owned(),
            on_path,
        }
    }

    fn report(daemon: DiscoverDaemon, sessions: Vec<DiscoverSession>) -> DiscoverReport {
        DiscoverReport {
            cli: DiscoverCli {
                path: "/bin/wells".into(),
                version: "0.4.4".into(),
            },
            protocol_version: "0.1.0".into(),
            daemon,
            state_dir: "/state".into(),
            caller: DiscoverCaller {
                in_wells_session: false,
                session_id: None,
            },
            agents: vec![agent("claude", true), agent("codex", false)],
            sessions,
        }
    }

    fn stopped() -> DiscoverDaemon {
        DiscoverDaemon {
            running: false,
            socket: "/tmp/d.sock".into(),
            version: None,
            protocol_version: None,
            compatible: None,
            hint: Some("wells daemon is not running".into()),
        }
    }

    #[test]
    fn summary_names_a_stopped_daemon_with_its_reason() {
        let text = summary_lines(&report(stopped(), Vec::new())).join("\n");
        for needle in [
            "daemon     not running (/tmp/d.sock)",
            "           wells daemon is not running",
            "caller     outside Wells",
            "on PATH    claude",
            "not found  codex",
            "sessions   0",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
    }

    #[test]
    fn summary_flags_an_incompatible_daemon_and_lists_owners() {
        let daemon = DiscoverDaemon {
            running: true,
            version: Some("9.0.0".into()),
            compatible: Some(false),
            ..stopped()
        };
        let session = DiscoverSession {
            id: "abc".into(),
            address: Some("t3".into()),
            name: Some("friday-fix".into()),
            state: "working".into(),
            owner: Some("friday".into()),
        };
        let text = summary_lines(&report(daemon, vec![session])).join("\n");
        assert!(text.contains("running 9.0.0 (/tmp/d.sock), NOT compatible"));
        assert!(text.contains("t3     working  friday-fix  owner friday"));
    }
}

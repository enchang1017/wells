//! CLI handlers and human-readable formatters for `wells preserve` and `wells recover`
//! (F39, ADR-0023).

use std::process::ExitCode;

use wells_core::{DaemonClient, RuntimePaths};
use wells_protocol::{
    SessionPreserveParams, SessionPreserveResult, SessionRecoverParams, SessionRecoverResult,
};

/// Resolves `--on` / `--off` / `--resume-cmd` flags into `Option<bool>` for `session.preserve`.
pub(crate) fn resolve_preserve_flag(on: bool, off: bool, has_resume_cmd: bool) -> Option<bool> {
    if on {
        Some(true)
    } else if off {
        Some(false)
    } else if has_resume_cmd {
        Some(true)
    } else {
        None
    }
}

/// Formats a [`SessionPreserveResult`] for human-readable CLI output.
pub(crate) fn format_preserve_human(res: &SessionPreserveResult) -> String {
    let mut out = String::new();
    let label = match (&res.address, &res.name) {
        (Some(addr), Some(name)) => format!("{} ({addr}, {name})", res.session_id),
        (Some(addr), None) => format!("{} ({addr})", res.session_id),
        (None, Some(name)) => format!("{} ({name})", res.session_id),
        (None, None) => res.session_id.to_string(),
    };
    out.push_str(&format!("Session:   {label}\n"));
    out.push_str(&format!(
        "Preserved: {}\n",
        if res.preserved { "yes" } else { "no" }
    ));
    out.push_str(&format!("Last CWD:  {}\n", res.last_cwd));
    if let Some(ref cmd) = res.recovery_command {
        out.push_str(&format!("Resume:    {cmd}\n"));
    }
    if let Some(src) = res.recovery_source {
        out.push_str(&format!("Source:    {src}\n"));
    }
    if res.manual_terminated {
        out.push_str("Terminated: manually killed (excluded from recovery)\n");
    }
    if let Some(ref from) = res.recovered_from_session_id {
        out.push_str(&format!("From:      {from}\n"));
    }
    for warn in &res.warnings {
        out.push_str(&format!("Warning:   {warn}\n"));
    }
    out
}

/// Formats a [`SessionRecoverResult`] for human-readable CLI output.
pub(crate) fn format_recover_human(res: &SessionRecoverResult) -> String {
    let mut out = String::new();
    let verb = if res.dry_run {
        "Would recover"
    } else {
        "Recovered"
    };
    out.push_str(&format!(
        "{verb}: {}  Skipped: {}\n",
        res.recovered.len(),
        res.skipped.len()
    ));

    for item in &res.recovered {
        let name_suffix = item
            .name
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        let new_id = item
            .new_session_id
            .as_ref()
            .map(|id| format!(" -> {id}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  + {}{new_id}{name_suffix}  cwd={}  source={}  cmd={}\n",
            item.source_session_id,
            item.cwd,
            item.source,
            item.command.join(" ")
        ));
        for warn in &item.warnings {
            out.push_str(&format!("    warning: {warn}\n"));
        }
    }

    for item in &res.skipped {
        let name_suffix = item
            .name
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  - {}{name_suffix}  [{}] {}\n",
            item.session_id, item.reason, item.detail
        ));
    }

    if !res.warnings.is_empty() && res.recovered.is_empty() {
        for warn in &res.warnings {
            out.push_str(&format!("warning: {warn}\n"));
        }
    }

    out
}

pub(crate) async fn handle_preserve(
    paths: RuntimePaths,
    params: SessionPreserveParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match client.session_preserve(&params).await {
        Ok(res) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res)
                        .expect("session.preserve result JSON serialization")
                );
            } else {
                print!("{}", format_preserve_human(&res));
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) async fn handle_recover(
    paths: RuntimePaths,
    params: SessionRecoverParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match client.session_recover(&params).await {
        Ok(res) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res)
                        .expect("session.recover result JSON serialization")
                );
            } else {
                print!("{}", format_recover_human(&res));
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use wells_protocol::{
        RecoveredSessionInfo, RecoverySkipReason, RecoverySource, SessionId, SkippedRecoveryInfo,
    };

    use super::*;

    #[test]
    fn resolve_preserve_flag_handles_all_combinations() {
        assert_eq!(resolve_preserve_flag(true, false, false), Some(true));
        assert_eq!(resolve_preserve_flag(false, true, false), Some(false));
        assert_eq!(resolve_preserve_flag(false, false, true), Some(true));
        assert_eq!(resolve_preserve_flag(false, false, false), None);
    }

    #[test]
    fn format_preserve_and_recover_human_outputs_key_fields() {
        let pres = SessionPreserveResult {
            session_id: SessionId::new("a1b2c3d4"),
            address: Some("t3".into()),
            name: Some("work".into()),
            preserved: true,
            last_cwd: "/tmp/sub".into(),
            recovery_command: Some("claude --resume sess_1234".into()),
            recovery_source: Some(RecoverySource::UserExplicit),
            manual_terminated: false,
            recovered_from_session_id: Some(SessionId::new("00112233")),
            warnings: vec!["binary not found".into()],
        };
        let rendered = format_preserve_human(&pres);
        assert!(rendered.contains("a1b2c3d4 (t3, work)"));
        assert!(rendered.contains("Preserved: yes"));
        assert!(rendered.contains("Last CWD:  /tmp/sub"));
        assert!(rendered.contains("Resume:    claude --resume sess_1234"));
        assert!(rendered.contains("Warning:   binary not found"));

        let rec = SessionRecoverResult {
            dry_run: true,
            recovered: vec![RecoveredSessionInfo {
                source_session_id: SessionId::new("a1b2c3d4"),
                new_session_id: None,
                address: None,
                name: Some("work".into()),
                cwd: "/tmp".into(),
                original_cwd: Some("/tmp/gone".into()),
                command: vec!["/bin/sh".into()],
                source: RecoverySource::ShellFallback,
                warnings: vec!["stale dir fallback".into()],
            }],
            skipped: vec![SkippedRecoveryInfo {
                session_id: SessionId::new("deadbeef"),
                name: Some("killed".into()),
                reason: RecoverySkipReason::ManuallyTerminated,
                detail: "manually terminated".into(),
            }],
            warnings: vec!["stale dir fallback".into()],
        };
        let rec_text = format_recover_human(&rec);
        assert!(rec_text.contains("Would recover: 1  Skipped: 1"));
        assert!(rec_text.contains("source=shell_fallback"));
        assert!(rec_text.contains("[manually_terminated]"));
        assert!(rec_text.contains("stale dir fallback"));
    }
}

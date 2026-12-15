//! CLI handlers and deterministic exit-code mapping for `wells supervise`,
//! `wells supervise-cancel`, and `wells parent-notify` (F38, ADR-0022).

use std::process::ExitCode;
use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};
use wells_core::{DaemonClient, RuntimePaths, next_supervision_id};
use wells_protocol::{
    OutputCondition, SessionParentNotifyParams, SessionSuperviseCancelParams,
    SessionSuperviseParams, SessionSuperviseResult, SuperviseMode, SuperviseStatus, WaitCondition,
};

/// Completed cleanly (all required children exited 0 / `done`).
pub const EXIT_CODE_SUPERVISE_OK: u8 = 0;
/// Completed with at least one failed child (non-zero exit code, signal, or `error`).
pub const EXIT_CODE_SUPERVISE_CHILD_FAILED: u8 = 1;
/// A watched child entered `blocked` (`Needs You`) waiting for human attention.
pub const EXIT_CODE_SUPERVISE_NEEDS_YOU: u8 = 2;
/// A watched child matched the configured output condition.
pub const EXIT_CODE_SUPERVISE_OUTPUT_MATCHED: u8 = 3;
/// Supervision deadline (`--timeout-ms`) elapsed.
pub const EXIT_CODE_SUPERVISE_TIMEOUT: u8 = 124;
/// Supervision was cancelled explicitly or interrupted by `SIGINT`.
pub const EXIT_CODE_SUPERVISE_INTERRUPTED: u8 = 130;

/// Maps [`SuperviseStatus`] onto its deterministic CLI [`ExitCode`].
pub fn supervise_exit_code(status: SuperviseStatus) -> ExitCode {
    match status {
        SuperviseStatus::Completed => ExitCode::from(EXIT_CODE_SUPERVISE_OK),
        SuperviseStatus::Failed => ExitCode::from(EXIT_CODE_SUPERVISE_CHILD_FAILED),
        SuperviseStatus::NeedsYou => ExitCode::from(EXIT_CODE_SUPERVISE_NEEDS_YOU),
        SuperviseStatus::OutputMatched => ExitCode::from(EXIT_CODE_SUPERVISE_OUTPUT_MATCHED),
        SuperviseStatus::TimedOut => ExitCode::from(EXIT_CODE_SUPERVISE_TIMEOUT),
        SuperviseStatus::Interrupted => ExitCode::from(EXIT_CODE_SUPERVISE_INTERRUPTED),
    }
}

/// Resolves the effective `parent` target for `wells supervise`:
/// - explicit `--parent` always wins;
/// - when both `targets` and `--parent` are empty/none, falls back to `$WELLS_SESSION_ID`;
/// - when `targets` is non-empty and `--parent` is omitted, keeps `parent = None` unless
///   `notify_parent` was explicitly toggled (in which case `$WELLS_SESSION_ID` is used if present).
pub fn resolve_supervise_parent(
    targets: &[String],
    explicit_parent: Option<String>,
    notify_parent: Option<bool>,
    env_session_id: Option<String>,
) -> Option<String> {
    if let Some(p) = explicit_parent
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Some(p);
    }
    let env_parent = env_session_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if targets.is_empty() || notify_parent.is_some() {
        env_parent
    } else {
        None
    }
}

/// Resolves the target session for `wells parent-notify` (`target` or `$WELLS_SESSION_ID`).
pub fn resolve_parent_notify_target(
    explicit_target: Option<String>,
    env_session_id: Option<String>,
) -> Result<String, String> {
    if let Some(t) = explicit_target
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Ok(t);
    }
    if let Some(env_id) = env_session_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Ok(env_id);
    }
    Err("parent-notify requires a TARGET or WELLS_SESSION_ID in the environment".to_owned())
}

/// Builds an optional [`OutputCondition`] from `--match`, `--match-regex`, and `--raw`.
pub fn build_output_condition(
    pattern: Option<String>,
    regex_pattern: Option<String>,
    raw: bool,
) -> Result<Option<OutputCondition>, String> {
    match (pattern, regex_pattern) {
        (Some(_), Some(_)) => Err("cannot specify both --match and --match-regex".to_owned()),
        (Some(p), None) => Ok(Some(OutputCondition {
            pattern: p,
            regex: false,
            raw,
        })),
        (None, Some(r)) => Ok(Some(OutputCondition {
            pattern: r,
            regex: true,
            raw,
        })),
        (None, None) => Ok(None),
    }
}

/// CLI options for `wells supervise`.
pub struct SuperviseCliOptions {
    pub targets: Vec<String>,
    pub parent: Option<String>,
    pub any: bool,
    pub states: Vec<WaitCondition>,
    pub output_match: Option<OutputCondition>,
    pub timeout_ms: Option<u64>,
    pub report_interval_ms: Option<u64>,
    pub interrupt_on_timeout: bool,
    pub interrupt_grace_ms: Option<u64>,
    pub force_interrupt: bool,
    pub interrupt_on_cancel: bool,
    pub notify_parent: Option<bool>,
    pub supervision_id: Option<String>,
    pub as_json: bool,
}

fn cli_supervision_id(explicit: Option<String>) -> String {
    explicit
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("cli-{}-{}", std::process::id(), next_supervision_id()))
}

pub async fn handle_supervise(paths: RuntimePaths, opts: SuperviseCliOptions) -> ExitCode {
    let supervision_id = cli_supervision_id(opts.supervision_id);
    let params = SessionSuperviseParams {
        supervision_id: Some(supervision_id.clone()),
        targets: opts.targets,
        parent: opts.parent,
        mode: if opts.any {
            SuperviseMode::Any
        } else {
            SuperviseMode::All
        },
        states: opts.states,
        output_match: opts.output_match,
        timeout_ms: opts.timeout_ms,
        report_interval_ms: opts.report_interval_ms,
        interrupt_on_timeout: opts.interrupt_on_timeout,
        interrupt_grace_ms: opts.interrupt_grace_ms,
        force_interrupt: opts.force_interrupt,
        notify_parent: opts.notify_parent,
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut sigint = signal(SignalKind::interrupt()).ok();

    let supervise_fut = client.session_supervise(&params);
    tokio::pin!(supervise_fut);

    let result = tokio::select! {
        res = &mut supervise_fut => res,
        _ = async {
            if let Some(ref mut s) = sigint {
                let _ = s.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            if let Ok(mut cancel_client) = DaemonClient::connect(&paths.socket_path).await {
                let _ = cancel_client
                    .session_supervise_cancel(&SessionSuperviseCancelParams {
                        supervision_id: Some(supervision_id.clone()),
                        interrupt_children: opts.interrupt_on_cancel,
                        grace_ms: opts.interrupt_grace_ms,
                        force: opts.force_interrupt,
                    })
                    .await;
            }
            let drain_ms = opts
                .interrupt_grace_ms
                .unwrap_or(wells_core::DEFAULT_KILL_GRACE_MS)
                .saturating_add(3_000);
            match tokio::time::timeout(Duration::from_millis(drain_ms), &mut supervise_fut).await {
                Ok(res) => res,
                Err(_) => {
                    eprintln!("interrupted supervision {supervision_id}");
                    return ExitCode::from(EXIT_CODE_SUPERVISE_INTERRUPTED);
                }
            }
        }
    };

    let outcome = match result {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if opts.as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome).expect("supervise result JSON serialization")
        );
    } else {
        print_supervise_human(&outcome);
    }

    supervise_exit_code(outcome.status)
}

fn print_supervise_human(res: &SessionSuperviseResult) {
    println!(
        "supervise {} status={} mode={} elapsed={}ms children={}",
        res.supervision_id,
        res.status,
        res.mode,
        res.elapsed_ms,
        res.children.len()
    );
    if let Some(ref reason) = res.reason {
        println!("  reason: {reason}");
    }
    if let Some(ref matched) = res.output_match {
        println!(
            "  output_match: session={} pattern={:?} line={:?}",
            matched.session_id, matched.pattern, matched.matched_line
        );
    }
    for (idx, report) in res.reports.iter().enumerate() {
        println!(
            "  report #{}: elapsed={}ms running={} completed={} failed={} blocked={}",
            idx + 1,
            report.elapsed_ms,
            report.running_count,
            report.completed_count,
            report.failed_count,
            report.blocked_count
        );
    }
    for child in &res.children {
        let label = child
            .name
            .as_deref()
            .or(child.address.as_deref())
            .unwrap_or(child.session_id.as_str());
        let exit_desc = match (child.exit_code, child.signal.as_deref()) {
            (Some(code), _) => format!("exit={code}"),
            (None, Some(sig)) => format!("signal={sig}"),
            (None, None) => format!("state={}", child.status.state),
        };
        println!("  - {} ({}) {}", label, child.session_id, exit_desc);
    }
    if let Some(ref interrupt) = res.interrupt {
        println!(
            "  interrupt: requested={} all_terminated={}",
            interrupt.requested, interrupt.all_terminated
        );
        for c in &interrupt.children {
            println!(
                "    * {} action={} verified_terminated={} pg_alive={}",
                c.session_id, c.action, c.verified_terminated, c.process_group_alive
            );
        }
    }
}

pub async fn handle_supervise_cancel(
    paths: RuntimePaths,
    params: SessionSuperviseCancelParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client.session_supervise_cancel(&params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result)
                .expect("supervise_cancel result JSON serialization")
        );
    } else {
        println!(
            "cancelled {} supervision(s): {:?}",
            result.cancelled_count, result.cancelled_ids
        );
        if let Some(ref interrupt) = result.interrupt {
            println!(
                "interrupt all_terminated={} ({} child(ren))",
                interrupt.all_terminated,
                interrupt.children.len()
            );
        }
    }
    ExitCode::SUCCESS
}

pub async fn handle_parent_notify(
    paths: RuntimePaths,
    params: SessionParentNotifyParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client.session_parent_notify(&params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("parent_notify result JSON serialization")
        );
    } else {
        println!(
            "parent_notify session={} enabled={} quiet_ms={}",
            result.session_id, result.enabled, result.quiet_ms
        );
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervise_exit_codes_distinguish_all_six_statuses() {
        assert_eq!(
            supervise_exit_code(SuperviseStatus::Completed),
            ExitCode::from(0)
        );
        assert_eq!(
            supervise_exit_code(SuperviseStatus::Failed),
            ExitCode::from(1)
        );
        assert_eq!(
            supervise_exit_code(SuperviseStatus::NeedsYou),
            ExitCode::from(2)
        );
        assert_eq!(
            supervise_exit_code(SuperviseStatus::OutputMatched),
            ExitCode::from(3)
        );
        assert_eq!(
            supervise_exit_code(SuperviseStatus::TimedOut),
            ExitCode::from(124)
        );
        assert_eq!(
            supervise_exit_code(SuperviseStatus::Interrupted),
            ExitCode::from(130)
        );
    }

    #[test]
    fn resolve_supervise_parent_and_parent_notify_target_fallbacks() {
        assert_eq!(
            resolve_supervise_parent(&[], None, None, Some("p1".into())),
            Some("p1".into())
        );
        assert_eq!(
            resolve_supervise_parent(&["t2".into()], None, None, Some("p1".into())),
            None
        );
        assert_eq!(
            resolve_supervise_parent(&["t2".into()], None, Some(false), Some("p1".into())),
            Some("p1".into())
        );
        assert_eq!(
            resolve_supervise_parent(&["t2".into()], Some("lead".into()), None, Some("p1".into())),
            Some("lead".into())
        );

        assert_eq!(
            resolve_parent_notify_target(Some("t1".into()), Some("env1".into())).unwrap(),
            "t1"
        );
        assert_eq!(
            resolve_parent_notify_target(None, Some("env1".into())).unwrap(),
            "env1"
        );
        assert!(resolve_parent_notify_target(None, None).is_err());
    }

    #[test]
    fn build_output_condition_rejects_conflicting_flags() {
        assert!(build_output_condition(Some("a".into()), Some("b".into()), false).is_err());
        assert_eq!(
            build_output_condition(Some("READY".into()), None, true).unwrap(),
            Some(OutputCondition {
                pattern: "READY".into(),
                regex: false,
                raw: true,
            })
        );
        assert_eq!(
            build_output_condition(None, Some(r"DONE \d+".into()), false).unwrap(),
            Some(OutputCondition {
                pattern: r"DONE \d+".into(),
                regex: true,
                raw: false,
            })
        );
        assert_eq!(build_output_condition(None, None, false).unwrap(), None);
    }
}

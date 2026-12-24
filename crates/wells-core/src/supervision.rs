//! Parent-child job supervision engine, output condition matching, verifiable interrupt
//! aggregation, and draft-safe parent notification dispatcher (F38, ADR-0022).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use regex::Regex;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use wells_protocol::{
    AgentState, AgentStatus, ChildInterruptResult, ChildJobStatus, DaemonEvent, InterruptReport,
    JsonRpcError, MessageEnvelope, OutputCondition, OutputMatchResult, ProcessState,
    SessionDeliverParams, SessionId, SessionInfo, SuperviseMode, SuperviseProgressReport,
    SuperviseStatus, WaitCondition,
};

use crate::message::{render_envelope, sender_label};
use crate::session::{SessionManager, match_wait_conditions};

/// Default watched conditions used by `session.supervise` when `params.states` is empty.
pub const DEFAULT_SUPERVISE_CONDITIONS: [WaitCondition; 4] = [
    WaitCondition::Exited,
    WaitCondition::Blocked,
    WaitCondition::Done,
    WaitCondition::Error,
];

/// Default setting for automatic draft-safe parent session notifications on child events.
pub const DEFAULT_PARENT_NOTIFY_ENABLED: bool = true;

/// Maximum Unicode scalar values kept in a reported matched output line or trailing snippet.
pub const MAX_MATCHED_LINE_CHARS: usize = 240;

/// Maximum Unicode scalar values kept in a parent notification reason snippet.
pub const MAX_PARENT_NOTIFY_REASON_CHARS: usize = 160;

static SUPERVISION_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Allocates a monotonic supervision identifier (`"sup-1"`, `"sup-2"`, ...).
pub fn next_supervision_id() -> String {
    let n = SUPERVISION_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("sup-{n}")
}

/// Validated, compiled [`OutputCondition`] ready to scan rendered or raw terminal output.
#[derive(Debug, Clone)]
pub struct CompiledOutputCondition {
    pattern: String,
    regex: Option<Regex>,
    raw: bool,
}

impl CompiledOutputCondition {
    /// Validates and compiles an [`OutputCondition`], returning `INVALID_PARAMS` (`-32602`)
    /// if `pattern` is empty or `regex == true` and the regular expression is invalid.
    pub fn compile(cond: &OutputCondition) -> Result<Self, JsonRpcError> {
        if cond.pattern.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "output_match.pattern must not be empty",
            ));
        }
        let regex = if cond.regex {
            Some(Regex::new(&cond.pattern).map_err(|err| {
                JsonRpcError::invalid_params(format!(
                    "invalid output_match regex {:?}: {err}",
                    cond.pattern
                ))
            })?)
        } else {
            None
        };
        Ok(Self {
            pattern: cond.pattern.clone(),
            regex,
            raw: cond.raw,
        })
    }

    /// Returns the original pattern string.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// Returns `true` when this condition uses a compiled regular expression.
    pub fn is_regex(&self) -> bool {
        self.regex.is_some()
    }

    /// Returns `true` when this condition scans raw ring-buffer bytes instead of rendered VT100 text.
    pub fn is_raw(&self) -> bool {
        self.raw
    }

    /// Searches `content` for the first matching line (or full-text regex match) and returns
    /// a sanitized bounded snippet if matched.
    pub fn find_match(&self, content: &str) -> Option<String> {
        if let Some(ref re) = self.regex {
            for line in content.lines() {
                if re.is_match(line) {
                    return Some(sanitize_single_line(line, MAX_MATCHED_LINE_CHARS));
                }
            }
            re.find(content)
                .map(|m| sanitize_single_line(m.as_str(), MAX_MATCHED_LINE_CHARS))
        } else {
            for line in content.lines() {
                if line.contains(&self.pattern) {
                    return Some(sanitize_single_line(line, MAX_MATCHED_LINE_CHARS));
                }
            }
            content
                .contains(&self.pattern)
                .then(|| sanitize_single_line(&self.pattern, MAX_MATCHED_LINE_CHARS))
        }
    }
}

/// Strips control characters, collapses newlines to spaces, trims whitespace, and bounds length.
pub fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut count = 0usize;
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        let mapped = match ch {
            '\r' | '\n' | '\t' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        if mapped == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(mapped);
        count += 1;
    }
    out.trim().to_owned()
}

/// Returns the last non-empty sanitized line of rendered terminal output, if any.
pub fn extract_last_non_empty_line(content: &str) -> Option<String> {
    content
        .lines()
        .rev()
        .map(|line| sanitize_single_line(line, MAX_MATCHED_LINE_CHARS))
        .find(|line| !line.is_empty())
}

/// Returns `(exit_code, signal)` extracted from a [`ProcessState`].
pub fn extract_process_exit(process: &ProcessState) -> (Option<i32>, Option<String>) {
    match process {
        ProcessState::Exited {
            exit_code, signal, ..
        } => (*exit_code, signal.clone()),
        ProcessState::Starting | ProcessState::Running { .. } => (None, None),
    }
}

/// Returns `true` when a session's state represents a failure:
/// - exited with non-zero exit code,
/// - terminated by a signal,
/// - exited with neither exit code nor signal (unknown abnormal termination), or
/// - still live in [`AgentState::Error`].
pub fn is_child_failed(process: &ProcessState, status: &AgentStatus) -> bool {
    match process {
        ProcessState::Exited {
            exit_code, signal, ..
        } => signal.is_some() || *exit_code != Some(0),
        ProcessState::Starting | ProcessState::Running { .. } => status.state == AgentState::Error,
    }
}

/// Builds a [`ChildJobStatus`] snapshot from session metadata, watched conditions, and trailing output.
pub fn classify_child_status(
    info: &SessionInfo,
    conditions: &[WaitCondition],
    last_line: Option<String>,
) -> ChildJobStatus {
    let (exit_code, signal) = extract_process_exit(&info.process);
    let matched_condition = match_wait_conditions(conditions, &info.process, &info.status);
    let needs_you = !info.process.is_exited() && info.status.state == AgentState::Blocked;
    let failed = is_child_failed(&info.process, &info.status);
    let completed = matched_condition.is_some_and(|cond| cond != WaitCondition::Blocked);

    ChildJobStatus {
        session_id: info.id.clone(),
        address: info.address.clone(),
        name: info.name.clone(),
        process: info.process.clone(),
        status: info.status.clone(),
        exit_code,
        signal,
        matched_condition,
        completed,
        failed,
        needs_you,
        last_line,
    }
}

/// Builds a periodic [`SuperviseProgressReport`] from current per-child snapshots.
pub fn build_progress_report(
    elapsed_ms: u64,
    timestamp_ms: u64,
    children: &[ChildJobStatus],
) -> SuperviseProgressReport {
    let running_count = children.iter().filter(|c| c.process.is_running()).count();
    let completed_count = children.iter().filter(|c| c.completed).count();
    let failed_count = children.iter().filter(|c| c.failed).count();
    let blocked_count = children.iter().filter(|c| c.needs_you).count();

    SuperviseProgressReport {
        elapsed_ms,
        timestamp_ms,
        running_count,
        completed_count,
        failed_count,
        blocked_count,
        children: children.to_vec(),
    }
}

/// Pure supervision completion decision computed by [`evaluate_supervision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperviseDecision {
    /// Final outcome status.
    pub status: SuperviseStatus,
    /// Primary child session that triggered completion, failure, attention, or output match.
    pub trigger_session_id: Option<SessionId>,
    /// Output match details when `status == SuperviseStatus::OutputMatched`.
    pub output_match: Option<OutputMatchResult>,
    /// Human-readable reason explaining the decision.
    pub reason: Option<String>,
}

/// Pure evaluator deciding whether a supervision run has reached a terminal state.
///
/// Evaluation precedence:
/// 1. `output_match` (if matched on any child -> [`SuperviseStatus::OutputMatched`]).
/// 2. `Blocked` / Needs You (when `WaitCondition::Blocked` is watched and any live child is
///    `Blocked` -> [`SuperviseStatus::NeedsYou`]).
/// 3. Completion aggregation according to `mode`:
///    - [`SuperviseMode::Any`]: resolves as soon as any child satisfies a watched condition
///      (`Failed` if that child failed, otherwise `Completed`).
///    - [`SuperviseMode::All`]: resolves once every child satisfies a watched condition
///      (`Failed` if any child failed, otherwise `Completed`).
pub fn evaluate_supervision(
    mode: SuperviseMode,
    conditions: &[WaitCondition],
    children: &[ChildJobStatus],
    output_match: Option<OutputMatchResult>,
) -> Option<SuperviseDecision> {
    if let Some(matched) = output_match {
        let trigger = matched.session_id.clone();
        let label = format_child_label(
            &matched.session_id,
            matched.address.as_deref(),
            matched.name.as_deref(),
        );
        return Some(SuperviseDecision {
            status: SuperviseStatus::OutputMatched,
            trigger_session_id: Some(trigger),
            reason: Some(format!(
                "child {label} matched output pattern {:?}",
                matched.pattern
            )),
            output_match: Some(matched),
        });
    }

    if conditions.contains(&WaitCondition::Blocked)
        && let Some(blocked) = children.iter().find(|c| c.needs_you)
    {
        let label = format_child_label(
            &blocked.session_id,
            blocked.address.as_deref(),
            blocked.name.as_deref(),
        );
        let detail = blocked
            .status
            .message
            .as_deref()
            .map(|m| {
                format!(
                    ": {}",
                    sanitize_single_line(m, MAX_PARENT_NOTIFY_REASON_CHARS)
                )
            })
            .unwrap_or_default();
        return Some(SuperviseDecision {
            status: SuperviseStatus::NeedsYou,
            trigger_session_id: Some(blocked.session_id.clone()),
            output_match: None,
            reason: Some(format!("child {label} needs human input{detail}")),
        });
    }

    if children.is_empty() {
        return None;
    }

    match mode {
        SuperviseMode::Any => {
            let trigger = children.iter().find(|c| c.completed)?;
            let label = format_child_label(
                &trigger.session_id,
                trigger.address.as_deref(),
                trigger.name.as_deref(),
            );
            if trigger.failed {
                Some(SuperviseDecision {
                    status: SuperviseStatus::Failed,
                    trigger_session_id: Some(trigger.session_id.clone()),
                    output_match: None,
                    reason: Some(format_child_failure_reason(&label, trigger)),
                })
            } else {
                Some(SuperviseDecision {
                    status: SuperviseStatus::Completed,
                    trigger_session_id: Some(trigger.session_id.clone()),
                    output_match: None,
                    reason: Some(format!("child {label} completed")),
                })
            }
        }
        SuperviseMode::All => {
            if !children.iter().all(|c| c.completed) {
                return None;
            }
            if let Some(failed) = children.iter().find(|c| c.failed) {
                let label = format_child_label(
                    &failed.session_id,
                    failed.address.as_deref(),
                    failed.name.as_deref(),
                );
                let failed_total = children.iter().filter(|c| c.failed).count();
                Some(SuperviseDecision {
                    status: SuperviseStatus::Failed,
                    trigger_session_id: Some(failed.session_id.clone()),
                    output_match: None,
                    reason: Some(format!(
                        "{failed_total}/{} child job(s) failed (first: {})",
                        children.len(),
                        format_child_failure_reason(&label, failed)
                    )),
                })
            } else {
                Some(SuperviseDecision {
                    status: SuperviseStatus::Completed,
                    trigger_session_id: children.last().map(|c| c.session_id.clone()),
                    output_match: None,
                    reason: Some(format!("all {} child job(s) completed", children.len())),
                })
            }
        }
    }
}

fn format_child_failure_reason(label: &str, child: &ChildJobStatus) -> String {
    if let Some(ref sig) = child.signal {
        format!("child {label} terminated by {sig}")
    } else if let Some(code) = child.exit_code {
        format!("child {label} exited with code {code}")
    } else if child.status.state == AgentState::Error {
        let msg = child
            .status
            .message
            .as_deref()
            .map(|m| {
                format!(
                    ": {}",
                    sanitize_single_line(m, MAX_PARENT_NOTIFY_REASON_CHARS)
                )
            })
            .unwrap_or_default();
        format!("child {label} reported error{msg}")
    } else {
        format!("child {label} exited abnormally")
    }
}

/// Aggregates per-child interrupt verification outcomes into an [`InterruptReport`].
pub fn summarize_interrupt_report(
    requested: bool,
    children: Vec<ChildInterruptResult>,
) -> InterruptReport {
    let all_terminated = children.iter().all(|c| c.verified_terminated);
    InterruptReport {
        requested,
        all_terminated,
        children,
    }
}

/// Formats a compact human-readable label for a child session (preferring `name (address)`).
pub fn format_child_label(id: &SessionId, address: Option<&str>, name: Option<&str>) -> String {
    match (name, address) {
        (Some(n), Some(addr)) => format!("{n} ({addr})"),
        (Some(n), None) => n.to_owned(),
        (None, Some(addr)) => addr.to_owned(),
        (None, None) => id.as_str().to_owned(),
    }
}

/// Child lifecycle event warranting a draft-safe notification to its parent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentNotificationKind {
    /// Child process exited normally or by signal.
    ChildExited {
        /// Exit code if exited normally.
        exit_code: Option<i32>,
        /// Signal name if terminated by signal.
        signal: Option<String>,
    },
    /// Child entered `Blocked` (`Needs You`) waiting for human attention.
    ChildBlocked {
        /// Optional status message / prompt reason.
        message: Option<String>,
        /// Timestamp when attention started (used for idempotency deduplication).
        since_ms: u64,
    },
    ChildFinished {
        state: AgentState,
        message: Option<String>,
        since_ms: u64,
    },
}

pub fn parent_notification_for_status_change(
    previous: &AgentStatus,
    current: &AgentStatus,
    timestamp_ms: u64,
) -> Option<ParentNotificationKind> {
    let entered = previous.state != current.state || previous.message != current.message;
    if !entered {
        return None;
    }
    match current.state {
        AgentState::Blocked => Some(ParentNotificationKind::ChildBlocked {
            message: current.message.clone(),
            since_ms: current
                .attention
                .as_ref()
                .map(|a| a.since_ms)
                .unwrap_or(timestamp_ms),
        }),
        AgentState::Done | AgentState::Error => Some(ParentNotificationKind::ChildFinished {
            state: current.state,
            message: current.message.clone(),
            since_ms: if current.updated_at_ms > 0 {
                current.updated_at_ms
            } else {
                timestamp_ms
            },
        }),
        AgentState::Idle | AgentState::Working => None,
    }
}

pub fn parent_notification_message(
    child_id: &SessionId,
    address: Option<&str>,
    name: Option<&str>,
    kind: &ParentNotificationKind,
) -> (MessageEnvelope, String) {
    let from = sanitize_single_line(&sender_label(address, name, child_id.as_str()), 80);
    let (event, body) = match kind {
        ParentNotificationKind::ChildExited { exit_code, signal } => {
            let body = match (signal, exit_code) {
                (Some(sig), _) => format!("signal={}", sanitize_single_line(sig, 32)),
                (None, Some(code)) => format!("code={code}"),
                (None, None) => String::new(),
            };
            ("exited", body)
        }
        ParentNotificationKind::ChildBlocked { message, .. } => ("needs_you", reason_text(message)),
        ParentNotificationKind::ChildFinished { state, message, .. } => {
            (agent_state_word(*state), reason_text(message))
        }
    };
    let envelope = MessageEnvelope {
        from,
        event: Some(event.to_owned()),
        ..MessageEnvelope::default()
    };
    (envelope, body)
}

pub fn format_parent_notification_text(
    child_id: &SessionId,
    address: Option<&str>,
    name: Option<&str>,
    kind: &ParentNotificationKind,
) -> String {
    let (envelope, body) = parent_notification_message(child_id, address, name, kind);
    render_envelope(&envelope, &body)
}

fn reason_text(message: &Option<String>) -> String {
    message
        .as_deref()
        .map(|m| sanitize_single_line(m, MAX_PARENT_NOTIFY_REASON_CHARS))
        .unwrap_or_default()
}

fn agent_state_word(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "idle",
        AgentState::Working => "working",
        AgentState::Blocked => "needs_you",
        AgentState::Done => "done",
        AgentState::Error => "error",
    }
}

/// Generates a deterministic F37 `idempotency_key` for a parent notification so duplicate events
/// can never deliver the same child exit or unchanged `Blocked` alert twice.
pub fn parent_notification_idempotency_key(
    child_id: &SessionId,
    kind: &ParentNotificationKind,
    timestamp_ms: u64,
) -> String {
    match kind {
        ParentNotificationKind::ChildExited { .. } => {
            format!("parent-notify:exit:{}", child_id.as_str())
        }
        ParentNotificationKind::ChildFinished {
            state, since_ms, ..
        } => format!(
            "parent-notify:{}:{}:{since_ms}",
            agent_state_word(*state),
            child_id.as_str()
        ),
        ParentNotificationKind::ChildBlocked { message, since_ms } => {
            let reason_tag = message
                .as_deref()
                .map(|m| sanitize_single_line(m, 48))
                .unwrap_or_default();
            let anchor = if *since_ms > 0 {
                *since_ms
            } else {
                timestamp_ms
            };
            if reason_tag.is_empty() {
                format!("parent-notify:blocked:{}:{anchor}", child_id.as_str())
            } else {
                format!(
                    "parent-notify:blocked:{}:{anchor}:{reason_tag}",
                    child_id.as_str()
                )
            }
        }
    }
}

/// Target metadata returned by [`SessionManager::parent_notification_target`] when a child event
/// is eligible for draft-safe parent delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParentNotifyTarget {
    pub parent_id: SessionId,
    pub quiet_ms: Option<u64>,
    pub child_address: Option<String>,
    pub child_name: Option<String>,
}

/// Background daemon task that watches child `SessionExited` and `Blocked` (`Needs You`)
/// events and delivers concise notifications to live parent sessions strictly via F37's
/// draft-safe `session.deliver` pipeline (`timeout_ms: Some(0)`, `allow_while_blocked: false`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ParentNotificationDispatcher;

impl ParentNotificationDispatcher {
    /// Spawns the background parent-notification listener until `shutdown_rx` signals `true`.
    pub fn spawn(
        sessions: Arc<SessionManager>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let mut rx = sessions.subscribe_events();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    recv = rx.recv() => {
                        match recv {
                            Ok(event) => {
                                handle_parent_notification_event(&sessions, event).await;
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        })
    }
}

async fn handle_parent_notification_event(sessions: &SessionManager, event: DaemonEvent) {
    let (child_id, fallback_name, kind, timestamp_ms) = match event {
        DaemonEvent::SessionExited {
            session_id,
            name,
            exit_code,
            signal,
            timestamp_ms,
        } => (
            session_id,
            name,
            ParentNotificationKind::ChildExited { exit_code, signal },
            timestamp_ms,
        ),
        DaemonEvent::SessionStatusChanged {
            session_id,
            name,
            previous,
            current,
            timestamp_ms,
        } => {
            let Some(kind) =
                parent_notification_for_status_change(&previous, &current, timestamp_ms)
            else {
                return;
            };
            (session_id, name, kind, timestamp_ms)
        }
        DaemonEvent::SessionSpawned { .. }
        | DaemonEvent::SessionMetaUpdated { .. }
        | DaemonEvent::SessionRemoved { .. } => return,
    };

    let Some(target) = sessions.parent_notification_target(&child_id) else {
        return;
    };

    let child_name = target.child_name.or(fallback_name);
    let (envelope, text) = parent_notification_message(
        &child_id,
        target.child_address.as_deref(),
        child_name.as_deref(),
        &kind,
    );
    let idempotency_key = parent_notification_idempotency_key(&child_id, &kind, timestamp_ms);

    // Route strictly through F37's draft-safe `deliver` pipeline:
    // - `timeout_ms: Some(0)` queues non-blockingly behind any active user draft/paste,
    // - `allow_while_blocked: false` refuses cleanly if the parent itself is `Blocked`,
    // - `idempotency_key` deduplicates repeated deliveries.
    let _ = sessions
        .deliver(SessionDeliverParams {
            target: target.parent_id.0,
            text,
            no_enter: false,
            idempotency_key: Some(idempotency_key),
            timeout_ms: Some(0),
            quiet_ms: target.quiet_ms,
            allow_while_blocked: false,
            envelope: Some(envelope),
        })
        .await;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wells_protocol::{
        AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, InterruptAction, SessionMeta, error_code,
    };

    use super::*;

    fn sample_info(
        id: &str,
        addr: &str,
        name: Option<&str>,
        process: ProcessState,
        state: AgentState,
        message: Option<&str>,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: Some(addr.to_owned()),
            name: name.map(str::to_owned),
            labels: BTreeMap::new(),
            command: vec!["sh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1000,
            process,
            status: AgentStatus {
                state,
                app: None,
                message: message.map(str::to_owned),
                updated_at_ms: 1000,
                attention: (state == AgentState::Blocked).then(|| AttentionInfo {
                    reason: message.map(str::to_owned),
                    choices: vec![],
                    since_ms: 1000,
                    inferred: false,
                }),
            },
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn output_condition_compiles_substring_and_regex_and_rejects_invalid_inputs() {
        // Empty pattern rejected.
        let err = CompiledOutputCondition::compile(&OutputCondition {
            pattern: String::new(),
            regex: false,
            raw: false,
        })
        .expect_err("empty pattern must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // Invalid regex rejected with INVALID_PARAMS.
        let err = CompiledOutputCondition::compile(&OutputCondition {
            pattern: "[unclosed".into(),
            regex: true,
            raw: false,
        })
        .expect_err("invalid regex must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // Substring match returns sanitized matching line.
        let sub = CompiledOutputCondition::compile(&OutputCondition {
            pattern: "BUILD_OK".into(),
            regex: false,
            raw: false,
        })
        .expect("compile substring");
        assert!(!sub.is_regex());
        assert_eq!(
            sub.find_match("step 1\n  BUILD_OK: 42ms\t\nstep 3"),
            Some("BUILD_OK: 42ms".to_owned())
        );
        assert_eq!(sub.find_match("still compiling..."), None);

        // Regex match works across lines.
        let re = CompiledOutputCondition::compile(&OutputCondition {
            pattern: r"PASS\s+\d+/\d+".into(),
            regex: true,
            raw: false,
        })
        .expect("compile regex");
        assert!(re.is_regex());
        assert_eq!(
            re.find_match("running...\nresult: PASS 12/12 tests\n"),
            Some("result: PASS 12/12 tests".to_owned())
        );
        assert_eq!(re.find_match("FAIL 1/12"), None);
    }

    #[test]
    fn classify_child_status_handles_zero_nonzero_signal_blocked_and_error() {
        let conds = DEFAULT_SUPERVISE_CONDITIONS;

        let ok = classify_child_status(
            &sample_info(
                "c1",
                "t2",
                Some("ok"),
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 2000,
                },
                AgentState::Idle,
                None,
            ),
            &conds,
            Some("all good".into()),
        );
        assert!(ok.completed);
        assert!(!ok.failed);
        assert!(!ok.needs_you);
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.matched_condition, Some(WaitCondition::Exited));

        let nonzero = classify_child_status(
            &sample_info(
                "c2",
                "t3",
                Some("bad"),
                ProcessState::Exited {
                    exit_code: Some(7),
                    signal: None,
                    exited_at_ms: 2000,
                },
                AgentState::Idle,
                None,
            ),
            &conds,
            None,
        );
        assert!(nonzero.completed);
        assert!(nonzero.failed);
        assert_eq!(nonzero.exit_code, Some(7));

        let signalled = classify_child_status(
            &sample_info(
                "c3",
                "t4",
                None,
                ProcessState::Exited {
                    exit_code: None,
                    signal: Some("SIGTERM".into()),
                    exited_at_ms: 2000,
                },
                AgentState::Idle,
                None,
            ),
            &conds,
            None,
        );
        assert!(signalled.completed);
        assert!(signalled.failed);
        assert_eq!(signalled.signal.as_deref(), Some("SIGTERM"));

        let blocked = classify_child_status(
            &sample_info(
                "c4",
                "t5",
                Some("ask"),
                ProcessState::Running { pid: 100 },
                AgentState::Blocked,
                Some("Approve deploy?"),
            ),
            &conds,
            None,
        );
        assert!(!blocked.completed);
        assert!(!blocked.failed);
        assert!(blocked.needs_you);
        assert_eq!(blocked.matched_condition, Some(WaitCondition::Blocked));

        let live_err = classify_child_status(
            &sample_info(
                "c5",
                "t6",
                Some("err"),
                ProcessState::Running { pid: 101 },
                AgentState::Error,
                Some("compile failed"),
            ),
            &[WaitCondition::Error, WaitCondition::Exited],
            None,
        );
        assert!(live_err.completed);
        assert!(live_err.failed);
        assert_eq!(live_err.matched_condition, Some(WaitCondition::Error));
    }

    #[test]
    fn evaluate_supervision_all_and_any_aggregation_and_precedence() {
        let conds = DEFAULT_SUPERVISE_CONDITIONS;
        let running = classify_child_status(
            &sample_info(
                "r1",
                "t1",
                Some("slow"),
                ProcessState::Running { pid: 10 },
                AgentState::Working,
                None,
            ),
            &conds,
            None,
        );
        let exited_ok = classify_child_status(
            &sample_info(
                "e1",
                "t2",
                Some("fast"),
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 2000,
                },
                AgentState::Idle,
                None,
            ),
            &conds,
            None,
        );
        let exited_fail = classify_child_status(
            &sample_info(
                "e2",
                "t3",
                Some("fail"),
                ProcessState::Exited {
                    exit_code: Some(42),
                    signal: None,
                    exited_at_ms: 2000,
                },
                AgentState::Idle,
                None,
            ),
            &conds,
            None,
        );
        let blocked = classify_child_status(
            &sample_info(
                "b1",
                "t4",
                Some("ask"),
                ProcessState::Running { pid: 11 },
                AgentState::Blocked,
                Some("Need key"),
            ),
            &conds,
            None,
        );

        // Mode::All with one running and one completed -> still waiting.
        assert_eq!(
            evaluate_supervision(
                SuperviseMode::All,
                &conds,
                &[running.clone(), exited_ok.clone()],
                None,
            ),
            None
        );

        // Mode::Any with one running and one exited_ok -> Completed immediately.
        let any_ok = evaluate_supervision(
            SuperviseMode::Any,
            &conds,
            &[running.clone(), exited_ok.clone()],
            None,
        )
        .expect("any resolves");
        assert_eq!(any_ok.status, SuperviseStatus::Completed);
        assert_eq!(any_ok.trigger_session_id, Some(SessionId::new("e1")));

        // Mode::Any with running + exited_fail -> Failed.
        let any_fail = evaluate_supervision(
            SuperviseMode::Any,
            &conds,
            &[running.clone(), exited_fail.clone()],
            None,
        )
        .expect("any fail resolves");
        assert_eq!(any_fail.status, SuperviseStatus::Failed);
        assert_eq!(any_fail.trigger_session_id, Some(SessionId::new("e2")));

        // Mode::All with exited_ok + exited_ok -> Completed.
        let all_ok = evaluate_supervision(
            SuperviseMode::All,
            &conds,
            &[exited_ok.clone(), exited_ok.clone()],
            None,
        )
        .expect("all ok resolves");
        assert_eq!(all_ok.status, SuperviseStatus::Completed);

        // Mode::All with exited_ok + exited_fail -> Failed.
        let all_fail = evaluate_supervision(
            SuperviseMode::All,
            &conds,
            &[exited_ok.clone(), exited_fail.clone()],
            None,
        )
        .expect("all fail resolves");
        assert_eq!(all_fail.status, SuperviseStatus::Failed);
        assert_eq!(all_fail.trigger_session_id, Some(SessionId::new("e2")));

        // Blocked child triggers NeedsYou early even in Mode::All when Blocked is watched.
        let needs_you = evaluate_supervision(
            SuperviseMode::All,
            &conds,
            &[running.clone(), blocked.clone()],
            None,
        )
        .expect("needs you triggers early");
        assert_eq!(needs_you.status, SuperviseStatus::NeedsYou);
        assert_eq!(needs_you.trigger_session_id, Some(SessionId::new("b1")));

        // When Blocked is NOT in watched conditions, blocked child does NOT trigger early.
        assert_eq!(
            evaluate_supervision(
                SuperviseMode::All,
                &[WaitCondition::Exited],
                &[running.clone(), blocked.clone()],
                None,
            ),
            None
        );

        // Output match takes precedence over everything else (even if child also exited).
        let matched = evaluate_supervision(
            SuperviseMode::All,
            &conds,
            std::slice::from_ref(&exited_ok),
            Some(OutputMatchResult {
                session_id: SessionId::new("e1"),
                address: Some("t2".into()),
                name: Some("fast".into()),
                pattern: "READY".into(),
                regex: false,
                matched_line: "READY".into(),
            }),
        )
        .expect("output match resolves");
        assert_eq!(matched.status, SuperviseStatus::OutputMatched);
        assert!(matched.output_match.is_some());
    }

    #[test]
    fn interrupt_report_summarizes_all_terminated_accurately() {
        let all_dead = summarize_interrupt_report(
            true,
            vec![
                ChildInterruptResult {
                    session_id: SessionId::new("c1"),
                    address: Some("t2".into()),
                    name: None,
                    action: InterruptAction::AlreadyExited,
                    verified_terminated: true,
                    process_group_alive: false,
                    exit_code: Some(0),
                    signal: None,
                    error: None,
                },
                ChildInterruptResult {
                    session_id: SessionId::new("c2"),
                    address: Some("t3".into()),
                    name: Some("stubborn".into()),
                    action: InterruptAction::EscalatedSigkill,
                    verified_terminated: true,
                    process_group_alive: false,
                    exit_code: None,
                    signal: Some("SIGKILL".into()),
                    error: None,
                },
            ],
        );
        assert!(all_dead.requested);
        assert!(all_dead.all_terminated);

        let partial = summarize_interrupt_report(
            true,
            vec![ChildInterruptResult {
                session_id: SessionId::new("c3"),
                address: Some("t4".into()),
                name: None,
                action: InterruptAction::Failed,
                verified_terminated: false,
                process_group_alive: true,
                exit_code: None,
                signal: None,
                error: Some("process group still alive".into()),
            }],
        );
        assert!(!partial.all_terminated);
    }

    #[test]
    fn parent_notification_formatting_filtering_and_idempotency_keys() {
        let sid = SessionId::new("child01");
        let exit_text = format_parent_notification_text(
            &sid,
            Some("t2"),
            Some("worker-1"),
            &ParentNotificationKind::ChildExited {
                exit_code: Some(0),
                signal: None,
            },
        );
        assert_eq!(
            exit_text,
            r#"<wells from="t2 worker-1" event="exited">code=0</wells>"#
        );

        let sig_text = format_parent_notification_text(
            &sid,
            Some("t2"),
            None,
            &ParentNotificationKind::ChildExited {
                exit_code: None,
                signal: Some("SIGKILL".into()),
            },
        );
        assert_eq!(
            sig_text,
            r#"<wells from="t2" event="exited">signal=SIGKILL</wells>"#
        );

        let blocked_text = format_parent_notification_text(
            &sid,
            Some("t3"),
            Some("deploy"),
            &ParentNotificationKind::ChildBlocked {
                message: Some("Approve\nrm -rf?\x07".into()),
                since_ms: 5000,
            },
        );
        assert_eq!(
            blocked_text,
            r#"<wells from="t3 deploy" event="needs_you">Approve rm -rf?</wells>"#
        );
        assert!(!blocked_text.contains('\n'));
        assert!(!blocked_text.contains('\x07'));

        // Idempotency keys are deterministic for exit and unchanged blocked state.
        let k_exit1 = parent_notification_idempotency_key(
            &sid,
            &ParentNotificationKind::ChildExited {
                exit_code: Some(0),
                signal: None,
            },
            100,
        );
        let k_exit2 = parent_notification_idempotency_key(
            &sid,
            &ParentNotificationKind::ChildExited {
                exit_code: Some(0),
                signal: None,
            },
            200,
        );
        assert_eq!(k_exit1, k_exit2);

        let k_blk1 = parent_notification_idempotency_key(
            &sid,
            &ParentNotificationKind::ChildBlocked {
                message: Some("Approve?".into()),
                since_ms: 5000,
            },
            5000,
        );
        let k_blk2 = parent_notification_idempotency_key(
            &sid,
            &ParentNotificationKind::ChildBlocked {
                message: Some("Approve?".into()),
                since_ms: 5000,
            },
            6000,
        );
        assert_eq!(k_blk1, k_blk2);

        // Status-change filter suppresses duplicate unchanged Blocked heartbeats.
        let working = AgentStatus {
            state: AgentState::Working,
            ..AgentStatus::default()
        };
        let blocked_a = AgentStatus {
            state: AgentState::Blocked,
            message: Some("Approve?".into()),
            ..AgentStatus::default()
        };
        let blocked_b = AgentStatus {
            state: AgentState::Blocked,
            message: Some("Different prompt?".into()),
            ..AgentStatus::default()
        };
        let notify = |prev: &AgentStatus, cur: &AgentStatus| {
            parent_notification_for_status_change(prev, cur, 42).is_some()
        };
        assert!(notify(&working, &blocked_a));
        assert!(!notify(&blocked_a, &blocked_a));
        assert!(notify(&blocked_a, &blocked_b));
        assert!(!notify(&blocked_a, &working));
    }

    #[test]
    fn parent_notification_fires_once_per_done_or_error_transition() {
        let sid = SessionId("child-1".into());
        let working = AgentStatus {
            state: AgentState::Working,
            ..AgentStatus::default()
        };
        let done = AgentStatus {
            state: AgentState::Done,
            message: Some("Refactor finished\nall tests green".into()),
            updated_at_ms: 7_000,
            ..AgentStatus::default()
        };
        let error = AgentStatus {
            state: AgentState::Error,
            message: None,
            updated_at_ms: 9_000,
            ..AgentStatus::default()
        };
        let idle = AgentStatus {
            state: AgentState::Idle,
            ..AgentStatus::default()
        };

        let kind = parent_notification_for_status_change(&working, &done, 1)
            .expect("working -> done notifies");
        assert_eq!(
            kind,
            ParentNotificationKind::ChildFinished {
                state: AgentState::Done,
                message: Some("Refactor finished\nall tests green".into()),
                since_ms: 7_000,
            }
        );
        assert_eq!(
            format_parent_notification_text(&sid, Some("t2"), Some("worker"), &kind),
            r#"<wells from="t2 worker" event="done">Refactor finished all tests green</wells>"#
        );
        assert_eq!(
            parent_notification_idempotency_key(&sid, &kind, 1),
            "parent-notify:done:child-1:7000"
        );

        assert!(parent_notification_for_status_change(&done, &done, 2).is_none());
        assert!(parent_notification_for_status_change(&done, &idle, 2).is_none());
        assert!(parent_notification_for_status_change(&done, &working, 2).is_none());

        let err_kind = parent_notification_for_status_change(&working, &error, 3)
            .expect("working -> error notifies");
        assert_eq!(
            format_parent_notification_text(&sid, Some("t2"), None, &err_kind),
            r#"<wells from="t2" event="error"></wells>"#
        );
        assert_eq!(
            parent_notification_idempotency_key(&sid, &err_kind, 3),
            "parent-notify:error:child-1:9000"
        );

        let later_done = AgentStatus {
            updated_at_ms: 12_000,
            ..done.clone()
        };
        let later_kind = parent_notification_for_status_change(&working, &later_done, 4)
            .expect("second turn done notifies");
        assert_ne!(
            parent_notification_idempotency_key(&sid, &later_kind, 4),
            parent_notification_idempotency_key(&sid, &kind, 1)
        );
    }

    #[test]
    fn default_supervise_conditions_cover_agent_completion() {
        assert_eq!(
            DEFAULT_SUPERVISE_CONDITIONS,
            [
                WaitCondition::Exited,
                WaitCondition::Blocked,
                WaitCondition::Done,
                WaitCondition::Error,
            ]
        );
    }

    #[test]
    fn progress_report_counts_all_buckets() {
        let conds = DEFAULT_SUPERVISE_CONDITIONS;
        let children = vec![
            classify_child_status(
                &sample_info(
                    "c1",
                    "t1",
                    None,
                    ProcessState::Running { pid: 1 },
                    AgentState::Working,
                    None,
                ),
                &conds,
                None,
            ),
            classify_child_status(
                &sample_info(
                    "c2",
                    "t2",
                    None,
                    ProcessState::Running { pid: 2 },
                    AgentState::Blocked,
                    Some("wait"),
                ),
                &conds,
                None,
            ),
            classify_child_status(
                &sample_info(
                    "c3",
                    "t3",
                    None,
                    ProcessState::Exited {
                        exit_code: Some(0),
                        signal: None,
                        exited_at_ms: 100,
                    },
                    AgentState::Idle,
                    None,
                ),
                &conds,
                None,
            ),
            classify_child_status(
                &sample_info(
                    "c4",
                    "t4",
                    None,
                    ProcessState::Exited {
                        exit_code: Some(2),
                        signal: None,
                        exited_at_ms: 100,
                    },
                    AgentState::Idle,
                    None,
                ),
                &conds,
                None,
            ),
        ];
        let report = build_progress_report(250, 1_700_000_000, &children);
        assert_eq!(report.running_count, 2);
        assert_eq!(report.blocked_count, 1);
        assert_eq!(report.completed_count, 2);
        assert_eq!(report.failed_count, 1);
    }
}

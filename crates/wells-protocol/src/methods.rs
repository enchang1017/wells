//! Typed JSON-RPC 2.0 method names, request/response payloads, and streaming notifications.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::collab::{COLLAB_EVENT_NOTIFICATION, collab_method};
use crate::events::DaemonEvent;
use crate::types::{
    AgentKind, AgentState, AgentStatus, ChildJobStatus, DeliveryStatus, InterruptReport,
    OutputCondition, OutputMatchResult, RecoveredSessionInfo, RecoverySource, SessionId,
    SessionInfo, SkippedRecoveryInfo, SuperviseMode, SuperviseProgressReport, SuperviseStatus,
    TeamRole, WaitCondition,
};

/// RPC method name constants for all 29 request/response methods.
pub mod method {
    /// Health check / liveness probe.
    pub const SERVER_PING: &str = "server.ping";
    /// Retrieve daemon runtime status, PID, uptime, and session counts.
    pub const SERVER_STATUS: &str = "server.status";
    /// Gracefully shut down the daemon.
    pub const SERVER_SHUTDOWN: &str = "server.shutdown";

    /// Spawn a new managed PTY session.
    pub const SESSION_SPAWN: &str = "session.spawn";
    /// List managed sessions.
    pub const SESSION_LIST: &str = "session.list";
    /// Fetch metadata for a single session by ID, name, or unique prefix.
    pub const SESSION_GET: &str = "session.get";
    /// Read rendered VT100 output or raw ring-buffer bytes from a session.
    pub const SESSION_READ: &str = "session.read";
    /// Send text and/or named special keys to a session's PTY stdin.
    pub const SESSION_SEND: &str = "session.send";
    /// Deliver an automated message with draft protection, blocked guard, FIFO queueing, and deduplication.
    pub const SESSION_DELIVER: &str = "session.deliver";
    /// Cancel one or all queued managed deliveries for a session.
    pub const SESSION_DELIVER_CANCEL: &str = "session.deliver_cancel";
    /// Resize a session's PTY and VT100 screen.
    pub const SESSION_RESIZE: &str = "session.resize";
    /// Report out-of-band semantic agent status (used by `wells report` hooks).
    pub const SESSION_REPORT: &str = "session.report";
    /// Send a quick reply to a session's PTY stdin and transition its status back to `working`.
    pub const SESSION_QUICK_REPLY: &str = "session.quick_reply";
    /// Update a session's agent identity, team metadata, task summary, or native session hash.
    pub const SESSION_UPDATE_META: &str = "session.update_meta";
    /// Set or remove arbitrary `key=value` labels on a session.
    pub const SESSION_LABEL: &str = "session.label";
    /// Adopt an existing live standalone session into a team without respawning it.
    pub const SESSION_ADOPT: &str = "session.adopt";
    /// Block until a session reaches one of the requested states or exits.
    pub const SESSION_WAIT: &str = "session.wait";
    /// Supervise a set of child jobs with output conditions, timed reports, and verifiable interrupts.
    pub const SESSION_SUPERVISE: &str = "session.supervise";
    /// Cancel one or all active supervisions, optionally terminating watched children with verification.
    pub const SESSION_SUPERVISE_CANCEL: &str = "session.supervise_cancel";
    /// Query or toggle draft-safe parent session notifications for child exit / Needs You events.
    pub const SESSION_PARENT_NOTIFY: &str = "session.parent_notify";
    /// Query or update explicit preservation opt-in and recovery command for a session (F39).
    pub const SESSION_PRESERVE: &str = "session.preserve";
    /// Recover preserved sessions interrupted by daemon crash or restart (F39).
    pub const SESSION_RECOVER: &str = "session.recover";
    /// Terminate a session's process group (`SIGTERM` -> grace -> `SIGKILL`).
    pub const SESSION_KILL: &str = "session.kill";
    /// Remove an exited (or force-killed) session from the daemon registry.
    pub const SESSION_REMOVE: &str = "session.remove";
    /// Attach interactively to a session's live output/input stream.
    pub const SESSION_ATTACH: &str = "session.attach";
    /// Read the daemon-hosted shared workspace layout document and its revision.
    pub const LAYOUT_GET: &str = "layout.get";
    /// Replace the shared workspace layout document when `base_revision` is current.
    pub const LAYOUT_UPDATE: &str = "layout.update";
    /// Long-poll until the shared workspace layout revision differs from `since_revision`.
    pub const LAYOUT_WATCH: &str = "layout.watch";

    /// Subscribe to real-time daemon lifecycle and status events.
    pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
}

/// Top-level alias for [`method::SESSION_UPDATE_META`].
pub const METHOD_SESSION_UPDATE_META: &str = method::SESSION_UPDATE_META;

/// Top-level alias for [`method::SESSION_QUICK_REPLY`].
pub const METHOD_SESSION_QUICK_REPLY: &str = method::SESSION_QUICK_REPLY;

/// Top-level alias for [`method::SESSION_LABEL`].
pub const METHOD_SESSION_LABEL: &str = method::SESSION_LABEL;

/// Top-level alias for [`method::SESSION_DELIVER`].
pub const METHOD_SESSION_DELIVER: &str = method::SESSION_DELIVER;

/// Top-level alias for [`method::SESSION_DELIVER_CANCEL`].
pub const METHOD_SESSION_DELIVER_CANCEL: &str = method::SESSION_DELIVER_CANCEL;

/// Top-level alias for [`method::SESSION_SUPERVISE`].
pub const METHOD_SESSION_SUPERVISE: &str = method::SESSION_SUPERVISE;

/// Top-level alias for [`method::SESSION_SUPERVISE_CANCEL`].
pub const METHOD_SESSION_SUPERVISE_CANCEL: &str = method::SESSION_SUPERVISE_CANCEL;

/// Top-level alias for [`method::SESSION_PARENT_NOTIFY`].
pub const METHOD_SESSION_PARENT_NOTIFY: &str = method::SESSION_PARENT_NOTIFY;

/// Top-level alias for [`method::SESSION_PRESERVE`].
pub const METHOD_SESSION_PRESERVE: &str = method::SESSION_PRESERVE;

/// Top-level alias for [`method::SESSION_RECOVER`].
pub const METHOD_SESSION_RECOVER: &str = method::SESSION_RECOVER;

/// Complete list of all 41 RPC method names exposed by `wells-core`.
pub const ALL_METHODS: [&str; 41] = [
    method::SERVER_PING,
    method::SERVER_STATUS,
    method::SERVER_SHUTDOWN,
    method::SESSION_SPAWN,
    method::SESSION_LIST,
    method::SESSION_GET,
    method::SESSION_READ,
    method::SESSION_SEND,
    method::SESSION_DELIVER,
    method::SESSION_DELIVER_CANCEL,
    method::SESSION_RESIZE,
    method::SESSION_REPORT,
    method::SESSION_QUICK_REPLY,
    method::SESSION_UPDATE_META,
    method::SESSION_LABEL,
    method::SESSION_ADOPT,
    method::SESSION_WAIT,
    method::SESSION_SUPERVISE,
    method::SESSION_SUPERVISE_CANCEL,
    method::SESSION_PARENT_NOTIFY,
    method::SESSION_PRESERVE,
    method::SESSION_RECOVER,
    method::SESSION_KILL,
    method::SESSION_REMOVE,
    method::SESSION_ATTACH,
    method::EVENTS_SUBSCRIBE,
    method::LAYOUT_GET,
    method::LAYOUT_UPDATE,
    method::LAYOUT_WATCH,
    collab_method::REGISTER,
    collab_method::LIST,
    collab_method::DISPATCH,
    collab_method::SEND,
    collab_method::READ,
    collab_method::TASK_GET,
    collab_method::TASK_LIST,
    collab_method::CLOSE,
    collab_method::EVENTS,
    collab_method::ACK,
    collab_method::INBOX_POST,
    collab_method::RESULT_SUBMIT,
];

/// Streaming JSON-RPC 2.0 notification method names used by attach and event streams.
pub mod notification {
    /// Client-to-daemon raw keystroke bytes for an attached session.
    pub const SESSION_INPUT: &str = "session.input";
    /// Daemon-to-client live raw PTY output bytes for an attached session.
    pub const SESSION_OUTPUT: &str = "session.output";
    /// Daemon-to-client initial VT100 formatted screen snapshot on attach.
    pub const SESSION_SNAPSHOT: &str = "session.snapshot";
    /// Daemon-to-client real-time [`DaemonEvent`] delivery for `events.subscribe`.
    pub const EVENTS_NOTIFICATION: &str = "events.notification";
}

/// Complete list of all 5 streaming notification method names.
pub const ALL_NOTIFICATIONS: [&str; 5] = [
    notification::SESSION_INPUT,
    notification::SESSION_OUTPUT,
    notification::SESSION_SNAPSHOT,
    notification::EVENTS_NOTIFICATION,
    COLLAB_EVENT_NOTIFICATION,
];

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Server methods
// ---------------------------------------------------------------------------

/// Parameters for `server.ping`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPingParams {}

/// Result for `server.ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPingResult {
    /// Always `true` when the daemon is responsive.
    pub pong: bool,
    /// Protocol semantic version advertised by the daemon.
    pub protocol_version: String,
    /// Daemon crate/binary version string.
    pub server_version: String,
    /// Current daemon UNIX epoch timestamp in milliseconds.
    pub timestamp_ms: u64,
}

/// Parameters for `server.status`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatusParams {}

/// Result for `server.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatusResult {
    /// Protocol semantic version advertised by the daemon.
    pub protocol_version: String,
    /// Daemon crate/binary version string (kept for compatibility; equals `binary_version`).
    pub server_version: String,
    /// Version of the running daemon binary. Empty when an older daemon omits it.
    #[serde(default)]
    pub binary_version: String,
    /// Daemon process ID.
    pub pid: u32,
    /// Daemon uptime in milliseconds.
    pub uptime_ms: u64,
    /// Total sessions tracked in registry (running + exited).
    pub session_count: usize,
    /// Number of currently running sessions.
    pub running_session_count: usize,
    /// Path to the active Unix Domain Socket.
    pub socket_path: String,
}

/// Parameters for `server.shutdown`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerShutdownParams {
    /// If `true`, forcefully terminate active sessions immediately.
    #[serde(default)]
    pub force: bool,
}

/// Result for `server.shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerShutdownResult {
    /// `true` once graceful shutdown has been initiated.
    pub shutting_down: bool,
}

// ---------------------------------------------------------------------------
// Session lifecycle & I/O methods
// ---------------------------------------------------------------------------

/// Parameters for `session.spawn`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSpawnParams {
    /// Optional human-readable unique name for the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Command and arguments to execute; empty defaults to the user's `$SHELL`.
    #[serde(default)]
    pub command: Vec<String>,
    /// Optional working directory; defaults to daemon's current directory or `$HOME`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Extra environment variables injected into the child process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Initial terminal width in columns (default 120).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    /// Initial terminal height in rows (default 36).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    /// Optional coding-agent kind (auto-detected from `command` if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    /// Optional team identifier grouping collaborating sessions. When omitted and the parent
    /// session belongs to a team, the daemon inherits the parent's team; the session is then
    /// registered as a member of the persisted team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Optional human-readable team name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    /// Optional role within a team (`solo`, `lead`, or `worker`; `worker` when inherited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TeamRole>,
    /// Optional parent session ID (e.g., Team Lead that spawned this worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Optional initial vendor-native session/conversation hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_hash: Option<String>,
    /// Optional short summary of the session's current task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    /// Optional git worktree path associated with this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Optional initial `key=value` labels attached to the spawned session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// Result for `session.spawn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSpawnResult {
    /// Newly created session metadata.
    pub session: SessionInfo,
}

/// Parameters for `session.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListParams {
    /// Whether to include exited sessions still retained in the registry (default `true`).
    #[serde(default = "default_true")]
    pub include_exited: bool,
}

impl Default for SessionListParams {
    fn default() -> Self {
        Self {
            include_exited: true,
        }
    }
}

/// Result for `session.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListResult {
    /// List of matching sessions.
    pub sessions: Vec<SessionInfo>,
}

/// Parameters for `session.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGetParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
}

/// Result for `session.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGetResult {
    /// Resolved session metadata.
    pub session: SessionInfo,
}

/// Parameters for `session.read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReadParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Optional maximum number of trailing lines to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<usize>,
    /// If `true`, return raw ring-buffer output instead of VT100-rendered text.
    #[serde(default)]
    pub raw: bool,
}

/// Result for `session.read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReadResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Whether `content` contains raw PTY stream data rather than rendered VT100 text.
    pub raw: bool,
    /// Rendered plain-text lines (newline-separated) or lossy UTF-8 raw output.
    pub content: String,
    /// Current terminal width in columns.
    pub cols: u16,
    /// Current terminal height in rows.
    pub rows: u16,
    /// `true` if older lines or bytes were truncated by the scrollback or ring buffer limit.
    #[serde(default)]
    pub truncated: bool,
}

/// Parameters for `session.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSendParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Optional UTF-8 text to write to the PTY stdin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// If `true`, suppress appending `\r` after `text`.
    #[serde(default)]
    pub no_enter: bool,
    /// Optional sequence of named special keys (e.g., `"ctrl-c"`, `"esc"`, `"enter"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

/// Result for `session.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSendResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Total number of bytes written to the PTY master.
    pub bytes_written: usize,
}

/// Parameters for `session.deliver`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeliverParams {
    /// Session short address (e.g., `"t1"`), name, exact ID, or unique ID prefix.
    pub target: String,
    /// UTF-8 message text to write to the session's PTY stdin.
    pub text: String,
    /// If `true`, suppress appending `\r` after `text`.
    #[serde(default)]
    pub no_enter: bool,
    /// Optional deduplication key preventing duplicate automated deliveries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Maximum time in milliseconds to wait in queue while the user is actively typing (`0` = non-blocking queue).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Explicit draft hold window in milliseconds; omitted uses `max(1500, draft_wait_secs)` from the daemon config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_ms: Option<u64>,
    /// If `true`, permit delivery while the session is in `blocked` (`Needs You`) state (default `false`).
    #[serde(default)]
    pub allow_while_blocked: bool,
    /// Optional agent-to-agent envelope; the daemon wraps `text` as `<wells from=... reply=...>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<crate::MessageEnvelope>,
}

/// Result for `session.deliver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeliverResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Unique identifier assigned to this managed delivery attempt.
    pub delivery_id: String,
    /// Final or queued delivery status.
    pub status: DeliveryStatus,
    /// Total number of bytes written to the PTY master (`0` unless `status == DeliveryStatus::Sent`).
    pub bytes_written: usize,
    /// Time in milliseconds spent waiting for draft protection before resolving.
    #[serde(default)]
    pub waited_ms: u64,
    /// Remaining queued deliveries for this session after this operation.
    #[serde(default)]
    pub queued_depth: usize,
    /// Optional human-readable explanation (for refusals, timeouts, cancellations, or deduplication).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Parameters for `session.deliver_cancel`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeliverCancelParams {
    /// Session short address (e.g., `"t1"`), name, exact ID, or unique ID prefix.
    pub target: String,
    /// Optional specific delivery ID to cancel; `None` cancels all queued deliveries for `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
}

/// Result for `session.deliver_cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeliverCancelResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Number of queued deliveries cancelled.
    pub cancelled: usize,
}

/// Parameters for `session.resize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResizeParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// New terminal width in columns.
    pub cols: u16,
    /// New terminal height in rows.
    pub rows: u16,
}

/// Result for `session.resize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResizeResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Applied width in columns.
    pub cols: u16,
    /// Applied height in rows.
    pub rows: u16,
}

/// Parameters for `session.report`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReportParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Reported semantic agent state (supports `needs_you` / `needs-you` alias -> `blocked`).
    pub state: AgentState,
    /// Optional reporting app identifier (e.g., `"claude"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Optional human-readable status message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional vendor-native session/conversation hash to bind on the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_hash: Option<String>,
    /// Optional short summary of the current task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    /// Optional suggested quick-reply choices (e.g., `["y", "n"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// Result for `session.report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReportResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Resulting status stored on the session.
    pub status: AgentStatus,
}

/// Parameters for `session.quick_reply`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionQuickReplyParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// UTF-8 reply text to write to the session's PTY stdin.
    pub text: String,
    /// If `true`, suppress appending `\r` after `text`.
    #[serde(default)]
    pub no_enter: bool,
}

/// Result for `session.quick_reply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionQuickReplyResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Total number of bytes written to the PTY master.
    pub bytes_written: usize,
    /// Resulting semantic status stored on the session after replying.
    pub status: AgentStatus,
}

/// Parameters for `session.update_meta`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUpdateMetaParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Optional updated coding-agent kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    /// Optional updated team ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Optional updated team name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    /// Optional updated team role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TeamRole>,
    /// Optional updated parent session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Optional vendor-native session/conversation hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_hash: Option<String>,
    /// Optional updated task summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    /// Optional updated git worktree path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

/// Result for `session.update_meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUpdateMetaResult {
    /// Updated session metadata snapshot.
    pub session: SessionInfo,
}

/// Parameters for `session.label`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLabelParams {
    /// Session short address (e.g., `"t1"`), name, exact ID, or unique ID prefix.
    pub target: String,
    /// Labels to insert or overwrite (`key -> value`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, String>,
    /// Label keys to remove from the session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

/// Result for `session.label`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLabelResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Monotonic short terminal address (e.g., `"t1"`), if assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Resulting full label map stored on the session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// Parameters for `session.adopt`. `session_id` and `team_id` are exact stable IDs; when
/// `create_team` is true, `team` is instead the requested new team name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAdoptParams {
    pub session_id: SessionId,
    pub team: String,
    #[serde(default)]
    pub create_team: bool,
}

/// Result for `session.adopt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAdoptResult {
    pub session: SessionInfo,
    pub team_id: String,
    pub team_name: String,
}

/// Parameters for `session.wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWaitParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Conditions that unblock the wait (e.g., `[Blocked, Done, Error, Exited]`).
    #[serde(default)]
    pub states: Vec<WaitCondition>,
    /// Optional maximum wait duration in milliseconds before returning `-32005` Timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Result for `session.wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWaitResult {
    /// Session metadata at the moment the wait resolved.
    pub session: SessionInfo,
    /// Specific condition that satisfied the wait.
    pub matched: WaitCondition,
}

/// Parameters for `session.supervise`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSuperviseParams {
    /// Optional client-supplied supervision ID (auto-assigned `"sup-N"` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_id: Option<String>,
    /// Explicit list of child targets (short addresses, names, IDs, or unique prefixes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// Optional parent session target; when `targets` is empty, supervises all children of `parent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Completion semantics (`all` default, or `any`).
    #[serde(default)]
    pub mode: SuperviseMode,
    /// Watched conditions (defaults to `[Exited, Blocked, Done, Error]` when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<WaitCondition>,
    /// Optional terminal output condition (substring or regex) watched across all children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_match: Option<OutputCondition>,
    /// Optional supervision deadline in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Optional periodic progress report interval in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_interval_ms: Option<u64>,
    /// If `true`, terminate still-running children via `killpg` when `timeout_ms` elapses.
    #[serde(default)]
    pub interrupt_on_timeout: bool,
    /// Optional grace period in milliseconds between `SIGTERM` and `SIGKILL` during interrupt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_grace_ms: Option<u64>,
    /// If `true`, escalate immediately to `SIGKILL` during interrupt without waiting for `SIGTERM`.
    #[serde(default)]
    pub force_interrupt: bool,
    /// Optional toggle applied to the resolved parent session's automatic child notification flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_parent: Option<bool>,
}

/// Result for `session.supervise`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSuperviseResult {
    /// Identifier of this supervision run.
    pub supervision_id: String,
    /// Aggregate outcome status.
    pub status: SuperviseStatus,
    /// Completion semantics used (`all` or `any`).
    pub mode: SuperviseMode,
    /// Resolved parent session ID, if provided or unambiguously shared by all children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Total elapsed wall time in milliseconds.
    pub elapsed_ms: u64,
    /// Child session that triggered `any`, `needs_you`, `output_matched`, or first failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_session_id: Option<SessionId>,
    /// Matched output details when `status == SuperviseStatus::OutputMatched`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_match: Option<OutputMatchResult>,
    /// Final status snapshot for every supervised child, including exact exit codes.
    pub children: Vec<ChildJobStatus>,
    /// Periodic timed progress reports captured while waiting (`report_interval_ms`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reports: Vec<SuperviseProgressReport>,
    /// Verifiable interrupt report when timeout-interrupt or cancel-interrupt occurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<InterruptReport>,
    /// Optional human-readable summary reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Parameters for `session.supervise_cancel`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSuperviseCancelParams {
    /// Specific supervision ID to cancel; `None` cancels all active supervisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_id: Option<String>,
    /// If `true`, terminate still-running watched children via `killpg` and verify termination.
    #[serde(default)]
    pub interrupt_children: bool,
    /// Optional grace period in milliseconds between `SIGTERM` and `SIGKILL`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_ms: Option<u64>,
    /// If `true`, escalate immediately to `SIGKILL`.
    #[serde(default)]
    pub force: bool,
}

/// Result for `session.supervise_cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSuperviseCancelResult {
    /// Cancelled supervision IDs.
    pub cancelled_ids: Vec<String>,
    /// Number of active supervisions cancelled.
    pub cancelled_count: usize,
    /// Verifiable interrupt report across watched children when `interrupt_children` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<InterruptReport>,
}

/// Parameters for `session.parent_notify`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionParentNotifyParams {
    /// Parent session short address (e.g., `"t1"`), name, exact ID, or unique ID prefix.
    pub target: String,
    /// `Some(true)` enables notifications, `Some(false)` disables them, `None` queries current state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Optional draft inactivity window override (milliseconds) for parent notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_ms: Option<u64>,
}

/// Result for `session.parent_notify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionParentNotifyResult {
    /// Resolved parent session ID.
    pub session_id: SessionId,
    /// Current parent notification enabled flag after applying any requested change.
    pub enabled: bool,
    /// Active draft inactivity window (milliseconds) used when delivering child notifications.
    pub quiet_ms: u64,
}

/// Parameters for `session.preserve` (F39, ADR-0023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPreserveParams {
    /// Target session short address, name, exact ID, or unique ID prefix.
    pub target: String,
    /// `Some(true)` enables preservation, `Some(false)` disables it, `None` queries current state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserved: Option<bool>,
    /// Optional explicit user-configured resume command string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_cmd: Option<String>,
    /// If `true`, clears any previously configured explicit user resume command.
    #[serde(default)]
    pub clear_resume_cmd: bool,
}

/// Result for `session.preserve` (F39, ADR-0023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPreserveResult {
    /// Resolved session ID.
    pub session_id: SessionId,
    /// Optional monotonic short terminal address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether this session is explicitly opted into crash/restart preservation.
    pub preserved: bool,
    /// Latest known working directory (updated live via OSC 7 / OSC 7577).
    pub last_cwd: String,
    /// Effective explicit or validated recovery command display string, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_command: Option<String>,
    /// Trust source associated with the current recovery plan, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_source: Option<RecoverySource>,
    /// Whether the session was manually terminated (`wells kill`).
    #[serde(default)]
    pub manual_terminated: bool,
    /// Prior session ID this session was recovered from, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_from_session_id: Option<SessionId>,
    /// Non-fatal validation warnings (e.g., resume binary not currently found on PATH).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Parameters for `session.recover` (F39, ADR-0023).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecoverParams {
    /// Optional specific persisted session ID, name, or unique prefix; `None` scans all preserved records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// If `true`, evaluate trust and directory plans without spawning any new PTY sessions.
    #[serde(default)]
    pub dry_run: bool,
    /// If `true`, also allow recovering preserved sessions that exited cleanly before shutdown
    /// (manually terminated sessions are STILL never recovered).
    #[serde(default)]
    pub include_exited: bool,
}

/// Result for `session.recover` (F39, ADR-0023).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecoverResult {
    /// Mirrors `params.dry_run`.
    pub dry_run: bool,
    /// Sessions recovered (or planned when `dry_run == true`).
    #[serde(default)]
    pub recovered: Vec<RecoveredSessionInfo>,
    /// Persisted sessions skipped, with structured reasons.
    #[serde(default)]
    pub skipped: Vec<SkippedRecoveryInfo>,
    /// Aggregate warnings across all evaluated records (stale directory fallback, rejected OSC 7577, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Parameters for `session.kill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionKillParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Optional grace period in milliseconds between `SIGTERM` and `SIGKILL` (default 2000ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_ms: Option<u64>,
    /// If `true`, skip `SIGTERM` grace period and send `SIGKILL` immediately.
    #[serde(default)]
    pub force: bool,
}

/// Result for `session.kill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionKillResult {
    /// Updated session metadata after termination.
    pub session: SessionInfo,
    /// `true` if termination required escalating to `SIGKILL`.
    pub escalated_sigkill: bool,
}

/// Parameters for `session.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRemoveParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// If `true`, kill a running session before removing it.
    #[serde(default)]
    pub force: bool,
}

/// Result for `session.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRemoveResult {
    /// Removed session ID.
    pub session_id: SessionId,
    /// `true` when the session was removed from the registry.
    pub removed: bool,
}

/// Parameters for `session.attach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachParams {
    /// Session name, exact ID, or unique ID prefix.
    pub target: String,
    /// Attaching client terminal width in columns.
    pub cols: u16,
    /// Attaching client terminal height in rows.
    pub rows: u16,
}

/// Result for `session.attach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachResult {
    /// Attached session metadata.
    pub session: SessionInfo,
    /// Negotiated terminal width in columns.
    pub cols: u16,
    /// Negotiated terminal height in rows.
    pub rows: u16,
}

// ---------------------------------------------------------------------------
// Event subscription
// ---------------------------------------------------------------------------

/// Parameters for `events.subscribe`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsSubscribeParams {
    /// Optional session target filter; `None` subscribes to all sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Result for `events.subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsSubscribeResult {
    /// `true` once event streaming is active on this connection.
    pub subscribed: bool,
}

// ---------------------------------------------------------------------------
// Streaming notification payloads
// ---------------------------------------------------------------------------

/// Client-to-daemon notification payload for `session.input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInputNotification {
    /// Attached session ID.
    pub session_id: SessionId,
    /// Raw stdin bytes to forward to the PTY master.
    pub data: Vec<u8>,
}

/// Daemon-to-client notification payload for `session.output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOutputNotification {
    /// Attached session ID.
    pub session_id: SessionId,
    /// Raw PTY output bytes emitted by the child process.
    pub data: Vec<u8>,
}

/// Daemon-to-client notification payload for `session.snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshotNotification {
    /// Attached session ID.
    pub session_id: SessionId,
    /// Snapshot screen width in columns.
    pub cols: u16,
    /// Snapshot screen height in rows.
    pub rows: u16,
    /// Zero-based cursor row.
    pub cursor_row: u16,
    /// Zero-based cursor column.
    pub cursor_col: u16,
    /// Whether the terminal cursor is currently hidden.
    #[serde(default)]
    pub cursor_hidden: bool,
    /// ANSI-formatted screen snapshot bytes (`vt100::Screen::contents_formatted()`).
    pub data: Vec<u8>,
}

/// Daemon-to-client notification payload for `events.notification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsNotification {
    /// Lifecycle or status event.
    pub event: DaemonEvent,
    /// Optional count of dropped events if a slow subscriber lagged behind the broadcast ring.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lagged: Option<u64>,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt::Debug;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use super::*;
    use crate::jsonrpc::{
        JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, decode_ndjson_line,
        encode_ndjson_line,
    };
    use crate::types::{DEFAULT_COLS, DEFAULT_ROWS, ProcessState};

    fn sample_session() -> SessionInfo {
        let mut labels = BTreeMap::new();
        labels.insert("env".into(), "dev".into());
        SessionInfo {
            id: SessionId::new("01sess01"),
            address: Some("t1".into()),
            name: Some("worker-1".into()),
            labels,
            command: vec!["claude".into(), "--continue".into()],
            cwd: "/tmp/repo".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1_700_000_000_000,
            process: ProcessState::Running { pid: 12345 },
            status: AgentStatus {
                state: AgentState::Working,
                app: Some("claude".into()),
                message: Some("Running tests".into()),
                updated_at_ms: 1_700_000_000_500,
                attention: None,
            },
            meta: crate::types::SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-alpha".into()),
                team_name: Some("Alpha".into()),
                role: TeamRole::Worker,
                parent_session_id: Some(SessionId::new("01lead00")),
                agent_session_hash: Some("sess_01234567".into()),
                task_summary: Some("Run suite".into()),
                worktree_path: None,
                foreground_agent: None,
            },
        }
    }

    fn assert_rpc_round_trip<P, R>(id: u64, rpc_method: &str, params: P, result: R)
    where
        P: Serialize + DeserializeOwned + PartialEq + Debug,
        R: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        let req = JsonRpcRequest::typed(id, rpc_method, &params).expect("build typed request");
        let req_line = encode_ndjson_line(&req).expect("encode request ndjson");
        let decoded_req = match decode_ndjson_line(&req_line).expect("decode request ndjson") {
            JsonRpcMessage::Request(r) => r,
            other => panic!("expected Request, got {other:?}"),
        };
        assert_eq!(decoded_req.method, rpc_method);
        let parsed_params: P = decoded_req.parse_params().expect("parse typed params");
        assert_eq!(parsed_params, params);

        let resp = JsonRpcResponse::typed_ok(id, &result).expect("build typed response");
        let resp_line = encode_ndjson_line(&resp).expect("encode response ndjson");
        let decoded_resp = match decode_ndjson_line(&resp_line).expect("decode response ndjson") {
            JsonRpcMessage::Response(r) => r,
            other => panic!("expected Response, got {other:?}"),
        };
        let parsed_result: R = decoded_resp.parse_result().expect("parse typed result");
        assert_eq!(parsed_result, result);
    }

    fn assert_notification_round_trip<P>(notif_method: &str, payload: P)
    where
        P: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        let notif =
            JsonRpcNotification::typed(notif_method, &payload).expect("build typed notification");
        let line = encode_ndjson_line(&notif).expect("encode notification ndjson");
        let decoded = match decode_ndjson_line(&line).expect("decode notification ndjson") {
            JsonRpcMessage::Notification(n) => n,
            other => panic!("expected Notification, got {other:?}"),
        };
        assert_eq!(decoded.method, notif_method);
        let parsed: P = decoded.parse_params().expect("parse notification params");
        assert_eq!(parsed, payload);
    }

    #[test]
    fn all_15_rpc_methods_round_trip_over_ndjson() {
        let session = sample_session();

        // 1. server.ping
        assert_rpc_round_trip(
            1,
            method::SERVER_PING,
            ServerPingParams {},
            ServerPingResult {
                pong: true,
                protocol_version: crate::PROTOCOL_VERSION.into(),
                server_version: "0.1.0".into(),
                timestamp_ms: 1_700_000_001_000,
            },
        );

        // 2. server.status
        assert_rpc_round_trip(
            2,
            method::SERVER_STATUS,
            ServerStatusParams {},
            ServerStatusResult {
                protocol_version: crate::PROTOCOL_VERSION.into(),
                server_version: "0.1.0".into(),
                binary_version: "0.1.0".into(),
                pid: 999,
                uptime_ms: 42_000,
                session_count: 3,
                running_session_count: 2,
                socket_path: "/tmp/wells-501/daemon.sock".into(),
            },
        );

        // 3. server.shutdown
        assert_rpc_round_trip(
            3,
            method::SERVER_SHUTDOWN,
            ServerShutdownParams { force: true },
            ServerShutdownResult {
                shutting_down: true,
            },
        );

        // 4. session.spawn
        let mut env = BTreeMap::new();
        env.insert("RUST_LOG".into(), "info".into());
        assert_rpc_round_trip(
            4,
            method::SESSION_SPAWN,
            SessionSpawnParams {
                name: Some("worker-1".into()),
                command: vec!["claude".into(), "--continue".into()],
                cwd: Some("/tmp/repo".into()),
                env,
                cols: Some(120),
                rows: Some(36),
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-alpha".into()),
                team_name: Some("Alpha".into()),
                role: Some(TeamRole::Worker),
                parent_session_id: Some(SessionId::new("01lead00")),
                agent_session_hash: Some("sess_01234567".into()),
                task_summary: Some("Run suite".into()),
                worktree_path: Some("/tmp/repo/.worktrees/w1".into()),
                labels: BTreeMap::from([("env".into(), "dev".into())]),
            },
            SessionSpawnResult {
                session: session.clone(),
            },
        );

        // 5. session.list
        assert_rpc_round_trip(
            5,
            method::SESSION_LIST,
            SessionListParams {
                include_exited: false,
            },
            SessionListResult {
                sessions: vec![session.clone()],
            },
        );

        // 6. session.get
        assert_rpc_round_trip(
            6,
            method::SESSION_GET,
            SessionGetParams {
                target: "worker-1".into(),
            },
            SessionGetResult {
                session: session.clone(),
            },
        );

        // 7. session.read
        assert_rpc_round_trip(
            7,
            method::SESSION_READ,
            SessionReadParams {
                target: "worker-1".into(),
                lines: Some(40),
                raw: false,
            },
            SessionReadResult {
                session_id: session.id.clone(),
                raw: false,
                content: "hello world\nready> ".into(),
                cols: 120,
                rows: 36,
                truncated: false,
            },
        );

        // 8. session.send
        assert_rpc_round_trip(
            8,
            method::SESSION_SEND,
            SessionSendParams {
                target: "worker-1".into(),
                text: Some("y".into()),
                no_enter: false,
                keys: vec!["ctrl-c".into()],
            },
            SessionSendResult {
                session_id: session.id.clone(),
                bytes_written: 3,
            },
        );

        // 8a. session.deliver
        assert_rpc_round_trip(
            19,
            METHOD_SESSION_DELIVER,
            SessionDeliverParams {
                target: "t1".into(),
                text: "echo hi".into(),
                no_enter: false,
                idempotency_key: Some("evt-001".into()),
                timeout_ms: Some(2_500),
                quiet_ms: Some(1_500),
                allow_while_blocked: false,
                envelope: None,
            },
            SessionDeliverResult {
                session_id: session.id.clone(),
                delivery_id: "dlv-1".into(),
                status: DeliveryStatus::Sent,
                bytes_written: 8,
                waited_ms: 120,
                queued_depth: 0,
                reason: None,
            },
        );

        // 8b. session.deliver_cancel
        assert_rpc_round_trip(
            20,
            METHOD_SESSION_DELIVER_CANCEL,
            SessionDeliverCancelParams {
                target: "t1".into(),
                delivery_id: Some("dlv-1".into()),
            },
            SessionDeliverCancelResult {
                session_id: session.id.clone(),
                cancelled: 1,
            },
        );

        // 9. session.resize
        assert_rpc_round_trip(
            9,
            method::SESSION_RESIZE,
            SessionResizeParams {
                target: "worker-1".into(),
                cols: 100,
                rows: 30,
            },
            SessionResizeResult {
                session_id: session.id.clone(),
                cols: 100,
                rows: 30,
            },
        );

        // 10. session.report
        assert_rpc_round_trip(
            10,
            method::SESSION_REPORT,
            SessionReportParams {
                target: "worker-1".into(),
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve command?".into()),
                session_hash: Some("sess_01234567".into()),
                task_summary: Some("Waiting approval".into()),
                choices: vec!["y".into(), "n".into()],
            },
            SessionReportResult {
                session_id: session.id.clone(),
                status: AgentStatus {
                    state: AgentState::Blocked,
                    app: Some("claude".into()),
                    message: Some("Approve command?".into()),
                    updated_at_ms: 1_700_000_002_000,
                    attention: Some(crate::types::AttentionInfo {
                        reason: Some("Approve command?".into()),
                        choices: vec!["y".into(), "n".into()],
                        since_ms: 1_700_000_002_000,
                        inferred: false,
                    }),
                },
            },
        );

        // 10a. session.quick_reply
        assert_rpc_round_trip(
            17,
            METHOD_SESSION_QUICK_REPLY,
            SessionQuickReplyParams {
                target: "worker-1".into(),
                text: "y".into(),
                no_enter: false,
            },
            SessionQuickReplyResult {
                session_id: session.id.clone(),
                bytes_written: 2,
                status: AgentStatus {
                    state: AgentState::Working,
                    app: Some("claude".into()),
                    message: None,
                    updated_at_ms: 1_700_000_003_000,
                    attention: None,
                },
            },
        );

        // 10b. session.update_meta
        assert_rpc_round_trip(
            16,
            METHOD_SESSION_UPDATE_META,
            SessionUpdateMetaParams {
                target: "worker-1".into(),
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-alpha".into()),
                team_name: Some("Alpha".into()),
                role: Some(TeamRole::Worker),
                parent_session_id: Some(SessionId::new("01lead00")),
                agent_session_hash: Some("sess_updated99".into()),
                task_summary: Some("Updated task".into()),
                worktree_path: Some("/tmp/repo/.worktrees/w1".into()),
            },
            SessionUpdateMetaResult {
                session: session.clone(),
            },
        );

        // 10c. session.label
        assert_rpc_round_trip(
            18,
            METHOD_SESSION_LABEL,
            SessionLabelParams {
                target: "t1".into(),
                set: BTreeMap::from([("stage".into(), "qa".into())]),
                remove: vec!["env".into()],
            },
            SessionLabelResult {
                session_id: session.id.clone(),
                address: Some("t1".into()),
                labels: BTreeMap::from([("stage".into(), "qa".into())]),
            },
        );

        // 11. session.wait
        assert_rpc_round_trip(
            11,
            method::SESSION_WAIT,
            SessionWaitParams {
                target: "worker-1".into(),
                states: vec![
                    WaitCondition::Blocked,
                    WaitCondition::Done,
                    WaitCondition::Exited,
                ],
                timeout_ms: Some(30_000),
            },
            SessionWaitResult {
                session: session.clone(),
                matched: WaitCondition::Blocked,
            },
        );

        // 12. session.kill
        assert_rpc_round_trip(
            12,
            method::SESSION_KILL,
            SessionKillParams {
                target: "worker-1".into(),
                grace_ms: Some(2_000),
                force: false,
            },
            SessionKillResult {
                session: session.clone(),
                escalated_sigkill: true,
            },
        );

        // 13. session.remove
        assert_rpc_round_trip(
            13,
            method::SESSION_REMOVE,
            SessionRemoveParams {
                target: "worker-1".into(),
                force: true,
            },
            SessionRemoveResult {
                session_id: session.id.clone(),
                removed: true,
            },
        );

        // 14. session.attach
        assert_rpc_round_trip(
            14,
            method::SESSION_ATTACH,
            SessionAttachParams {
                target: "worker-1".into(),
                cols: 120,
                rows: 40,
            },
            SessionAttachResult {
                session: session.clone(),
                cols: 120,
                rows: 40,
            },
        );

        // 15. events.subscribe
        assert_rpc_round_trip(
            15,
            method::EVENTS_SUBSCRIBE,
            EventsSubscribeParams {
                target: Some("worker-1".into()),
            },
            EventsSubscribeResult { subscribed: true },
        );

        // 16. session.supervise
        assert_rpc_round_trip(
            16,
            method::SESSION_SUPERVISE,
            SessionSuperviseParams {
                supervision_id: Some("sup-42".into()),
                targets: vec!["t2".into(), "t3".into()],
                parent: Some("t1".into()),
                mode: SuperviseMode::All,
                states: vec![WaitCondition::Exited, WaitCondition::Blocked],
                output_match: Some(OutputCondition {
                    pattern: "READY".into(),
                    regex: false,
                    raw: false,
                }),
                timeout_ms: Some(5_000),
                report_interval_ms: Some(1_000),
                interrupt_on_timeout: true,
                interrupt_grace_ms: Some(500),
                force_interrupt: false,
                notify_parent: Some(false),
            },
            SessionSuperviseResult {
                supervision_id: "sup-42".into(),
                status: SuperviseStatus::Completed,
                mode: SuperviseMode::All,
                parent_session_id: Some(SessionId::new("01lead00")),
                elapsed_ms: 120,
                trigger_session_id: Some(SessionId::new("01sess01")),
                output_match: None,
                children: vec![ChildJobStatus {
                    session_id: SessionId::new("01sess01"),
                    address: Some("t2".into()),
                    name: Some("worker-1".into()),
                    process: ProcessState::Exited {
                        exit_code: Some(0),
                        signal: None,
                        exited_at_ms: 1_700_000_002_000,
                    },
                    status: AgentStatus::default(),
                    exit_code: Some(0),
                    signal: None,
                    matched_condition: Some(WaitCondition::Exited),
                    completed: true,
                    failed: false,
                    needs_you: false,
                    last_line: Some("done".into()),
                }],
                reports: vec![],
                interrupt: None,
                reason: None,
            },
        );

        // 17. session.supervise_cancel
        assert_rpc_round_trip(
            17,
            method::SESSION_SUPERVISE_CANCEL,
            SessionSuperviseCancelParams {
                supervision_id: Some("sup-42".into()),
                interrupt_children: true,
                grace_ms: Some(250),
                force: false,
            },
            SessionSuperviseCancelResult {
                cancelled_ids: vec!["sup-42".into()],
                cancelled_count: 1,
                interrupt: Some(InterruptReport {
                    requested: true,
                    all_terminated: true,
                    children: vec![],
                }),
            },
        );

        // 18. session.parent_notify
        assert_rpc_round_trip(
            18,
            method::SESSION_PARENT_NOTIFY,
            SessionParentNotifyParams {
                target: "t1".into(),
                enabled: Some(false),
                quiet_ms: Some(2_000),
            },
            SessionParentNotifyResult {
                session_id: SessionId::new("01lead00"),
                enabled: false,
                quiet_ms: 2_000,
            },
        );

        // 19. session.preserve
        assert_rpc_round_trip(
            19,
            method::SESSION_PRESERVE,
            SessionPreserveParams {
                target: "t1".into(),
                preserved: Some(true),
                resume_cmd: Some("claude --resume sess_01234567".into()),
                clear_resume_cmd: false,
            },
            SessionPreserveResult {
                session_id: SessionId::new("01sess01"),
                address: Some("t1".into()),
                name: Some("worker-1".into()),
                preserved: true,
                last_cwd: "/tmp/repo/sub".into(),
                recovery_command: Some("claude --resume sess_01234567".into()),
                recovery_source: Some(RecoverySource::UserExplicit),
                manual_terminated: false,
                recovered_from_session_id: None,
                warnings: vec![],
            },
        );

        // 20. session.recover
        assert_rpc_round_trip(
            20,
            method::SESSION_RECOVER,
            SessionRecoverParams {
                target: Some("worker-1".into()),
                dry_run: true,
                include_exited: false,
            },
            SessionRecoverResult {
                dry_run: true,
                recovered: vec![RecoveredSessionInfo {
                    source_session_id: SessionId::new("01sess01"),
                    new_session_id: None,
                    address: None,
                    name: Some("worker-1".into()),
                    cwd: "/tmp/repo".into(),
                    original_cwd: Some("/tmp/repo/deleted".into()),
                    command: vec!["/bin/sh".into()],
                    source: RecoverySource::ShellFallback,
                    warnings: vec!["stale last_cwd fell back to /tmp/repo".into()],
                }],
                skipped: vec![SkippedRecoveryInfo {
                    session_id: SessionId::new("01sess02"),
                    name: Some("killed".into()),
                    reason: crate::types::RecoverySkipReason::ManuallyTerminated,
                    detail: "session was manually terminated via session.kill".into(),
                }],
                warnings: vec!["stale last_cwd fell back to /tmp/repo".into()],
            },
        );
    }

    #[test]
    fn all_4_streaming_notifications_round_trip_over_ndjson() {
        let sid = SessionId::new("01sess01");

        assert_notification_round_trip(
            notification::SESSION_INPUT,
            SessionInputNotification {
                session_id: sid.clone(),
                data: b"ls -la\r".to_vec(),
            },
        );

        assert_notification_round_trip(
            notification::SESSION_OUTPUT,
            SessionOutputNotification {
                session_id: sid.clone(),
                data: b"\x1b[32mok\x1b[0m\r\n".to_vec(),
            },
        );

        assert_notification_round_trip(
            notification::SESSION_SNAPSHOT,
            SessionSnapshotNotification {
                session_id: sid.clone(),
                cols: 120,
                rows: 36,
                cursor_row: 4,
                cursor_col: 12,
                cursor_hidden: false,
                data: b"\x1b[2J\x1b[Hprompt> ".to_vec(),
            },
        );

        assert_notification_round_trip(
            notification::EVENTS_NOTIFICATION,
            EventsNotification {
                event: DaemonEvent::SessionRemoved {
                    session_id: sid,
                    name: Some("worker-1".into()),
                    timestamp_ms: 1_700_000_005_000,
                },
                lagged: Some(2),
            },
        );
    }

    #[test]
    fn default_params_deserialize_from_empty_json_object() {
        let list: SessionListParams = serde_json::from_str("{}").expect("default list params");
        assert!(list.include_exited);

        let shutdown: ServerShutdownParams =
            serde_json::from_str("{}").expect("default shutdown params");
        assert!(!shutdown.force);

        let spawn: SessionSpawnParams = serde_json::from_str("{}").expect("default spawn params");
        assert!(spawn.command.is_empty());
        assert!(spawn.env.is_empty());

        let sub: EventsSubscribeParams =
            serde_json::from_str("{}").expect("default subscribe params");
        assert!(sub.target.is_none());

        let deliver: SessionDeliverParams = serde_json::from_value(serde_json::json!({
            "target": "t1",
            "text": "hello"
        }))
        .expect("minimal deliver params");
        assert!(!deliver.no_enter);
        assert!(deliver.idempotency_key.is_none());
        assert!(deliver.timeout_ms.is_none());
        assert!(deliver.quiet_ms.is_none());
        assert!(!deliver.allow_while_blocked);

        let cancel: SessionDeliverCancelParams = serde_json::from_value(serde_json::json!({
            "target": "t1"
        }))
        .expect("minimal deliver_cancel params");
        assert!(cancel.delivery_id.is_none());

        let supervise: SessionSuperviseParams =
            serde_json::from_str("{}").expect("default supervise params");
        assert_eq!(supervise.mode, SuperviseMode::All);
        assert!(supervise.targets.is_empty());
        assert!(!supervise.interrupt_on_timeout);

        let sup_cancel: SessionSuperviseCancelParams =
            serde_json::from_str("{}").expect("default supervise_cancel params");
        assert!(sup_cancel.supervision_id.is_none());
        assert!(!sup_cancel.interrupt_children);

        let parent_notify: SessionParentNotifyParams = serde_json::from_value(serde_json::json!({
            "target": "t1"
        }))
        .expect("minimal parent_notify params");
        assert!(parent_notify.enabled.is_none());
        assert!(parent_notify.quiet_ms.is_none());

        let preserve: SessionPreserveParams = serde_json::from_value(serde_json::json!({
            "target": "t1"
        }))
        .expect("minimal preserve params");
        assert!(preserve.preserved.is_none());
        assert!(preserve.resume_cmd.is_none());
        assert!(!preserve.clear_resume_cmd);

        let recover: SessionRecoverParams =
            serde_json::from_str("{}").expect("default recover params");
        assert!(recover.target.is_none());
        assert!(!recover.dry_run);
        assert!(!recover.include_exited);
    }

    #[test]
    fn rpc_params_normalize_aliases_and_reject_missing_required_fields() {
        let report_req = JsonRpcRequest::new(
            100_u64,
            method::SESSION_REPORT,
            Some(serde_json::json!({
                "target": "worker-1",
                "state": "NEEDS_YOU",
                "app": "claude",
                "message": "Need approval"
            })),
        );
        let parsed: SessionReportParams = report_req.parse_params().expect("parse report alias");
        assert_eq!(parsed.state, AgentState::Blocked);

        let wait_req = JsonRpcRequest::new(
            101_u64,
            method::SESSION_WAIT,
            Some(serde_json::json!({
                "target": "worker-1",
                "states": ["needs-you", "EXITED"]
            })),
        );
        let wait_parsed: SessionWaitParams = wait_req.parse_params().expect("parse wait aliases");
        assert_eq!(
            wait_parsed.states,
            vec![WaitCondition::Blocked, WaitCondition::Exited]
        );

        let bad_resize = JsonRpcRequest::new(
            102_u64,
            method::SESSION_RESIZE,
            Some(serde_json::json!({ "target": "worker-1", "cols": 80 })),
        );
        assert!(bad_resize.parse_params::<SessionResizeParams>().is_err());
    }
}

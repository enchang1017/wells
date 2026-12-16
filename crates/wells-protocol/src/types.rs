//! Core domain DTOs shared across daemon, CLI, UI clients, and tests.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

/// Default terminal width in columns when spawning a session.
pub const DEFAULT_COLS: u16 = 120;
/// Default terminal height in rows when spawning a session.
pub const DEFAULT_ROWS: u16 = 36;

/// Opaque unique identifier assigned to each managed PTY session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    /// Creates a new [`SessionId`] from a string value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the underlying identifier string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for SessionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SessionId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Terminal viewport dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    /// Width in columns.
    pub cols: u16,
    /// Height in rows.
    pub rows: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        }
    }
}

/// OS-level lifecycle state of the hosted PTY child process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessState {
    /// PTY and child process are initializing.
    Starting,
    /// Child process is alive with the given OS process ID.
    Running {
        /// Child process ID (also process group leader).
        pid: u32,
    },
    /// Child process has terminated.
    Exited {
        /// Exit status code if exited normally.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Signal name (e.g., `"SIGTERM"`, `"SIGKILL"`) if terminated by signal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        /// UNIX epoch timestamp in milliseconds when exit was observed.
        exited_at_ms: u64,
    },
}

impl ProcessState {
    /// Returns `true` if the child process is currently running.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    /// Returns `true` if the child process has exited.
    pub fn is_exited(&self) -> bool {
        matches!(self, Self::Exited { .. })
    }

    /// Returns the child PID if currently running.
    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Running { pid } => Some(*pid),
            Self::Starting | Self::Exited { .. } => None,
        }
    }
}

/// Error returned when parsing an invalid [`AgentState`] string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error(
    "invalid agent state {0:?}; expected one of: idle, working, blocked (or needs_you), done, error"
)]
pub struct ParseAgentStateError(pub String);

/// Semantic agent status reported via OSC 7501 or `wells report`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// Waiting for work or freshly spawned.
    #[default]
    Idle,
    /// Actively executing a task.
    Working,
    /// Waiting for user approval, input, or attention (normalizes `needs_you` / `needs-you`).
    Blocked,
    /// Completed the current task successfully.
    Done,
    /// Encountered an error requiring investigation.
    Error,
}

impl AgentState {
    /// Canonical lowercase wire representation of this state.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for AgentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentState {
    type Err = ParseAgentStateError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "idle" => Ok(Self::Idle),
            "working" => Ok(Self::Working),
            "blocked" | "needs_you" | "needs-you" => Ok(Self::Blocked),
            "done" => Ok(Self::Done),
            "error" => Ok(Self::Error),
            _ => Err(ParseAgentStateError(raw.to_owned())),
        }
    }
}

impl<'de> Deserialize<'de> for AgentState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Self>().map_err(de::Error::custom)
    }
}

/// Structured human-attention metadata attached to an [`AgentStatus`] when a session
/// requires user input or approval (either reported explicitly or inferred by the stuck detector).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionInfo {
    /// Optional human-readable reason describing what action is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Optional suggested quick-reply choices (e.g., `["y", "n"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// UNIX epoch timestamp in milliseconds when attention was first requested.
    pub since_ms: u64,
    /// `true` when attention was inferred by the daemon stuck detector rather than explicitly reported.
    #[serde(default)]
    pub inferred: bool,
}

/// Full semantic agent status snapshot stored on a session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentStatus {
    /// Semantic agent state.
    pub state: AgentState,
    /// Optional reporting application name (e.g., `"claude"`, `"codex"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Optional human-readable status message (e.g., `"Approve rm -rf?"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// UNIX epoch timestamp in milliseconds when status was last updated.
    pub updated_at_ms: u64,
    /// Optional structured attention metadata when the session needs human action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionInfo>,
}

/// Error returned when parsing an invalid [`WaitCondition`] string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error(
    "invalid wait condition {0:?}; expected one of: idle, working, blocked (or needs_you), done, error, exited"
)]
pub struct ParseWaitConditionError(pub String);

/// Target condition watched by `session.wait`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitCondition {
    /// Matches [`AgentState::Idle`].
    Idle,
    /// Matches [`AgentState::Working`].
    Working,
    /// Matches [`AgentState::Blocked`] (also parses `needs_you` / `needs-you`).
    Blocked,
    /// Matches [`AgentState::Done`].
    Done,
    /// Matches [`AgentState::Error`].
    Error,
    /// Matches [`ProcessState::Exited`].
    Exited,
}

impl WaitCondition {
    /// Canonical lowercase wire representation of this condition.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Error => "error",
            Self::Exited => "exited",
        }
    }

    /// Evaluates whether the given session state satisfies this wait condition.
    pub fn matches(&self, process: &ProcessState, status: &AgentStatus) -> bool {
        match self {
            Self::Exited => process.is_exited(),
            Self::Idle => !process.is_exited() && status.state == AgentState::Idle,
            Self::Working => !process.is_exited() && status.state == AgentState::Working,
            Self::Blocked => !process.is_exited() && status.state == AgentState::Blocked,
            Self::Done => !process.is_exited() && status.state == AgentState::Done,
            Self::Error => !process.is_exited() && status.state == AgentState::Error,
        }
    }
}

impl fmt::Display for WaitCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WaitCondition {
    type Err = ParseWaitConditionError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "idle" => Ok(Self::Idle),
            "working" => Ok(Self::Working),
            "blocked" | "needs_you" | "needs-you" => Ok(Self::Blocked),
            "done" => Ok(Self::Done),
            "error" => Ok(Self::Error),
            "exited" => Ok(Self::Exited),
            _ => Err(ParseWaitConditionError(raw.to_owned())),
        }
    }
}

impl<'de> Deserialize<'de> for WaitCondition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Self>().map_err(de::Error::custom)
    }
}

/// Error returned when parsing an invalid [`AgentKind`] string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid agent kind {0:?}; must be a non-empty identifier")]
pub struct ParseAgentKindError(pub String);

/// Coding agent vendor / runtime identity associated with a session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AgentKind {
    /// Antigravity (`agy`).
    Agy,
    /// Anthropic Claude Code (`claude`).
    Claude,
    /// OpenAI Codex CLI (`codex`).
    Codex,
    /// xAI Grok CLI (`grok`).
    Grok,
    /// Google Gemini CLI (`gemini`).
    Gemini,
    /// Cursor Agent (`cursor-agent`).
    Cursor,
    /// OpenCode (`opencode`).
    Opencode,
    /// Generic interactive shell (`zsh`, `bash`, `fish`, etc.).
    Shell,
    /// Custom or user-configured agent identifier.
    Custom(String),
}

impl AgentKind {
    /// Canonical wire string representation for this agent kind.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Opencode => "opencode",
            Self::Shell => "shell",
            Self::Custom(name) => name.as_str(),
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentKind {
    type Err = ParseAgentKindError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ParseAgentKindError(raw.to_owned()));
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "agy" => Ok(Self::Agy),
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "grok" => Ok(Self::Grok),
            "gemini" => Ok(Self::Gemini),
            "cursor" => Ok(Self::Cursor),
            "opencode" => Ok(Self::Opencode),
            "shell" => Ok(Self::Shell),
            _ => Ok(Self::Custom(trimmed.to_ascii_lowercase())),
        }
    }
}

impl Serialize for AgentKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AgentKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Self>().map_err(de::Error::custom)
    }
}

/// Error returned when parsing an invalid [`TeamRole`] string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid team role {0:?}; expected one of: solo, lead, worker")]
pub struct ParseTeamRoleError(pub String);

/// Collaboration role of a session within a cross-agent team.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    /// Standalone session not participating as a team lead or worker.
    #[default]
    Solo,
    /// Coordinating lead session that spawns and supervises workers.
    Lead,
    /// Worker session assigned a subtask under a team or parent session.
    Worker,
}

impl TeamRole {
    /// Canonical lowercase wire representation of this role.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Solo => "solo",
            Self::Lead => "lead",
            Self::Worker => "worker",
        }
    }

    /// Returns `true` when this role is [`TeamRole::Solo`].
    pub fn is_solo(&self) -> bool {
        matches!(self, Self::Solo)
    }
}

impl fmt::Display for TeamRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TeamRole {
    type Err = ParseTeamRoleError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "solo" => Ok(Self::Solo),
            "lead" => Ok(Self::Lead),
            "worker" => Ok(Self::Worker),
            _ => Err(ParseTeamRoleError(raw.to_owned())),
        }
    }
}

impl<'de> Deserialize<'de> for TeamRole {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Self>().map_err(de::Error::custom)
    }
}

/// Cross-vendor agent identity, team hierarchy, and native session-hash metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Identified coding agent vendor or runtime kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    /// Optional team identifier grouping collaborating sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Optional human-readable team name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    /// Role of this session (`solo`, `lead`, or `worker`).
    #[serde(default)]
    pub role: TeamRole,
    /// Optional parent session ID (e.g., Team Lead that spawned this worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Vendor-native conversation/session ID used to resume the agent with full context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_hash: Option<String>,
    /// Optional short summary of the session's current task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    /// Optional git worktree path associated with an isolated worker session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Transient identity observed from the managed PTY foreground process group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_agent: Option<AgentKind>,
}

/// Complete metadata snapshot of a managed session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Unique session identifier.
    pub id: SessionId,
    /// Monotonic short terminal address (e.g., `"t1"`, `"t2"`), never reused after exit or removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable unique session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Arbitrary `key=value` labels attached to this session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Command and arguments executed inside the PTY.
    pub command: Vec<String>,
    /// Working directory where the session was started.
    pub cwd: String,
    /// Current terminal width in columns.
    pub cols: u16,
    /// Current terminal height in rows.
    pub rows: u16,
    /// UNIX epoch timestamp in milliseconds when the session was spawned.
    pub created_at_ms: u64,
    /// OS process lifecycle state.
    pub process: ProcessState,
    /// Semantic agent status.
    pub status: AgentStatus,
    /// Cross-vendor agent identity, team hierarchy, and vendor-native session hash metadata.
    #[serde(default)]
    pub meta: SessionMeta,
}

/// Outcome status reported by `session.deliver`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// Payload was written atomically to the target session's PTY stdin.
    Sent,
    /// Payload was accepted into the session's FIFO delivery queue (non-blocking `timeout_ms = 0`).
    Queued,
    /// Wait window elapsed while the user was still typing/pasting; zero bytes were written.
    TimedOut,
    /// Queued delivery was cancelled explicitly (`session.deliver_cancel`) or because the session exited.
    Cancelled,
    /// Refused because the session is in `blocked` (`Needs You`) state and `allow_while_blocked` is `false`.
    BlockedRefused,
    /// Ignored because an identical `idempotency_key` is already queued or was already delivered.
    DuplicateIgnored,
}

impl DeliveryStatus {
    /// Canonical lowercase snake_case wire representation of this delivery status.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Queued => "queued",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::BlockedRefused => "blocked_refused",
            Self::DuplicateIgnored => "duplicate_ignored",
        }
    }
}

impl fmt::Display for DeliveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an invalid [`SuperviseMode`] string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid supervise mode {0:?}; expected one of: all, any")]
pub struct ParseSuperviseModeError(pub String);

/// Completion aggregation semantics for `session.supervise`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperviseMode {
    /// Wait until every watched child reaches a completion condition (early-stops on `Blocked` / output match).
    #[default]
    All,
    /// Complete as soon as any watched child reaches a watched condition or output match.
    Any,
}

impl SuperviseMode {
    /// Canonical lowercase snake_case wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }
}

impl fmt::Display for SuperviseMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SuperviseMode {
    type Err = ParseSuperviseModeError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "any" => Ok(Self::Any),
            _ => Err(ParseSuperviseModeError(raw.to_owned())),
        }
    }
}

impl<'de> Deserialize<'de> for SuperviseMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Self>().map_err(de::Error::custom)
    }
}

/// Final outcome status returned by `session.supervise`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperviseStatus {
    /// Required child jobs completed cleanly (exit code 0 / `done`, no failure or signal).
    Completed,
    /// Supervision completed with at least one failed child (non-zero exit code, signal, or `error`).
    Failed,
    /// A watched child entered `blocked` (`Needs You`) waiting for human attention.
    NeedsYou,
    /// A watched child's terminal output matched the requested [`OutputCondition`].
    OutputMatched,
    /// Supervision deadline (`timeout_ms`) elapsed before completion.
    TimedOut,
    /// Supervision was cancelled explicitly via `session.supervise_cancel` or `SIGINT`.
    Interrupted,
}

impl SuperviseStatus {
    /// Canonical lowercase snake_case wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::NeedsYou => "needs_you",
            Self::OutputMatched => "output_matched",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
        }
    }
}

impl fmt::Display for SuperviseStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Output condition watched across supervised children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputCondition {
    /// Substring or regular expression pattern to match against child output.
    pub pattern: String,
    /// If `true`, interpret `pattern` as a regular expression; otherwise literal substring match.
    #[serde(default)]
    pub regex: bool,
    /// If `true`, scan the raw PTY ring buffer instead of VT100-rendered plain text.
    #[serde(default)]
    pub raw: bool,
}

/// Details of the child session and line that satisfied an [`OutputCondition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputMatchResult {
    /// Matching child session identifier.
    pub session_id: SessionId,
    /// Optional monotonic short terminal address (e.g., `"t2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable child session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Pattern that matched.
    pub pattern: String,
    /// Whether `pattern` was evaluated as a regular expression.
    #[serde(default)]
    pub regex: bool,
    /// Matching output line or bounded snippet.
    pub matched_line: String,
}

/// Per-child snapshot included in supervision results and timed progress reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildJobStatus {
    /// Child session identifier.
    pub session_id: SessionId,
    /// Optional monotonic short terminal address (e.g., `"t2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable child session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Current OS process lifecycle state.
    pub process: ProcessState,
    /// Current semantic agent status.
    pub status: AgentStatus,
    /// Exact exit code when the child exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Termination signal name when killed by signal (e.g., `"SIGTERM"`, `"SIGKILL"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// First watched [`WaitCondition`] currently satisfied by this child, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_condition: Option<WaitCondition>,
    /// `true` when this child has reached a non-blocked watched completion condition.
    pub completed: bool,
    /// `true` when this child exited non-zero, died by signal, or is in `error` state.
    pub failed: bool,
    /// `true` when this live child is currently in `blocked` (`Needs You`) state.
    pub needs_you: bool,
    /// Optional last non-empty rendered output line from this child's screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_line: Option<String>,
}

/// Periodic timed progress report captured during `session.supervise`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperviseProgressReport {
    /// Milliseconds elapsed since supervision began.
    pub elapsed_ms: u64,
    /// UNIX epoch timestamp in milliseconds when this report was captured.
    pub timestamp_ms: u64,
    /// Number of watched children still running.
    pub running_count: usize,
    /// Number of watched children that have reached completion.
    pub completed_count: usize,
    /// Number of watched children that failed.
    pub failed_count: usize,
    /// Number of live watched children currently in `blocked` (`Needs You`) state.
    pub blocked_count: usize,
    /// Per-child status snapshots at this tick.
    pub children: Vec<ChildJobStatus>,
}

/// Action taken against a single child process group during a supervision interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptAction {
    /// Child had already exited and its process group was no longer alive.
    AlreadyExited,
    /// Child process group terminated cleanly after `SIGTERM`.
    SignalledSigterm,
    /// Child process group required escalation to `SIGKILL` (or `force = true`).
    EscalatedSigkill,
    /// Child was not signalled (e.g., `interrupt_children = false`).
    NotSignalled,
    /// Termination failed or process group could not be verified terminated.
    Failed,
}

impl InterruptAction {
    /// Canonical lowercase snake_case wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AlreadyExited => "already_exited",
            Self::SignalledSigterm => "signalled_sigterm",
            Self::EscalatedSigkill => "escalated_sigkill",
            Self::NotSignalled => "not_signalled",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for InterruptAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Per-child verifiable interrupt result produced when stopping supervised children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildInterruptResult {
    /// Child session identifier.
    pub session_id: SessionId,
    /// Optional monotonic short terminal address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable child session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Action taken to stop this child.
    pub action: InterruptAction,
    /// `true` iff the child exited and its OS process group is verified dead (`killpg` zero orphans).
    pub verified_terminated: bool,
    /// Live OS check (`is_process_group_alive`) right after interrupt handling.
    pub process_group_alive: bool,
    /// Final exit code if exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Final termination signal name if killed by signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// Optional diagnostic error if termination could not be verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate verifiable interrupt report across all supervised children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptReport {
    /// `true` when child termination was requested (`interrupt_on_timeout` or `interrupt_children`).
    pub requested: bool,
    /// `true` iff every child in `children` has `verified_terminated == true`.
    pub all_terminated: bool,
    /// Per-child interrupt verification outcomes.
    pub children: Vec<ChildInterruptResult>,
}

/// Trust source describing how a preserved session's recovery command was chosen (F39, ADR-0023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoverySource {
    /// Explicitly configured by the user via `session.preserve` (`--resume-cmd`).
    UserExplicit,
    /// Synthesized from a built-in coding-agent adapter and a validated native session hash.
    AgentAdapter,
    /// Validated OSC 7577 Program Resume Protocol metadata emitted inside the PTY.
    Osc7577,
    /// Re-running the session's original spawn command.
    OriginalCommand,
    /// Safe fallback to an interactive shell (`$SHELL` or `/bin/sh`).
    ShellFallback,
}

impl RecoverySource {
    /// Canonical lowercase snake_case wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UserExplicit => "user_explicit",
            Self::AgentAdapter => "agent_adapter",
            Self::Osc7577 => "osc7577",
            Self::OriginalCommand => "original_command",
            Self::ShellFallback => "shell_fallback",
        }
    }
}

impl fmt::Display for RecoverySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured reason why a persisted session record was skipped during `session.recover` (F39).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoverySkipReason {
    /// Duplicate-start protection: the session or its recovered successor is already running.
    AlreadyRunning,
    /// Session was explicitly terminated by the user (`wells kill` / `session.kill`).
    ManuallyTerminated,
    /// Session was never explicitly opted into preservation (`preserved == false`).
    NotPreserved,
    /// Session exited cleanly on its own before daemon shutdown/crash.
    ExitedCleanly,
    /// Configured recovery command failed trust or executable validation.
    InvalidCommand,
    /// Record still belongs to a different live daemon process sharing `state_dir`.
    OwnerAlive,
    /// Session was already recovered into a newer successor record in an earlier restart.
    AlreadyRecovered,
}

impl RecoverySkipReason {
    /// Canonical lowercase snake_case wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already_running",
            Self::ManuallyTerminated => "manually_terminated",
            Self::NotPreserved => "not_preserved",
            Self::ExitedCleanly => "exited_cleanly",
            Self::InvalidCommand => "invalid_command",
            Self::OwnerAlive => "owner_alive",
            Self::AlreadyRecovered => "already_recovered",
        }
    }
}

impl fmt::Display for RecoverySkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Details of one preserved session recovered (or planned during `--dry-run`) by `session.recover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveredSessionInfo {
    /// Persisted session ID that was recovered.
    pub source_session_id: SessionId,
    /// Newly spawned live session ID (`None` when `dry_run == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_session_id: Option<SessionId>,
    /// Assigned monotonic short terminal address (`None` when `dry_run == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Effective human-readable session name assigned to the recovered session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Effective working directory used for the recovered session.
    pub cwd: String,
    /// Original recorded `last_cwd` / `cwd` when directory fallback occurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_cwd: Option<String>,
    /// Validated command vector launched (or planned) for recovery.
    pub command: Vec<String>,
    /// Trust source of the validated recovery command.
    pub source: RecoverySource,
    /// Structured warnings encountered while validating or spawning this recovery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Details of one persisted session skipped during `session.recover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRecoveryInfo {
    /// Persisted session identifier.
    pub session_id: SessionId,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Structured skip reason.
    pub reason: RecoverySkipReason,
    /// Human-readable explanation.
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_state_parsing_and_alias_normalization() {
        let valid_cases = [
            ("idle", AgentState::Idle),
            ("IDLE", AgentState::Idle),
            ("working", AgentState::Working),
            ("Working", AgentState::Working),
            ("blocked", AgentState::Blocked),
            ("Blocked", AgentState::Blocked),
            ("needs_you", AgentState::Blocked),
            ("NEEDS_YOU", AgentState::Blocked),
            ("needs-you", AgentState::Blocked),
            ("  Needs-You  ", AgentState::Blocked),
            ("done", AgentState::Done),
            ("DONE", AgentState::Done),
            ("error", AgentState::Error),
            ("Error", AgentState::Error),
        ];

        for (raw, expected) in valid_cases {
            let parsed: AgentState = raw.parse().expect("valid agent state");
            assert_eq!(parsed, expected, "input={raw:?}");

            let json = serde_json::to_string(raw).expect("quote raw string");
            let deser: AgentState = serde_json::from_str(&json).expect("deserialize agent state");
            assert_eq!(deser, expected, "json={json}");

            // Canonical serialization always uses normalized snake_case.
            let canon = serde_json::to_string(&deser).expect("serialize canonical state");
            assert_eq!(canon, format!("{:?}", expected.as_str()));
        }
    }

    #[test]
    fn agent_state_rejects_unknown_values() {
        for invalid in ["", "   ", "running", "exited", "waiting", "needs you"] {
            assert!(
                invalid.parse::<AgentState>().is_err(),
                "expected error for {invalid:?}"
            );
            let json = serde_json::to_string(invalid).expect("quote invalid string");
            assert!(
                serde_json::from_str::<AgentState>(&json).is_err(),
                "expected serde error for {json}"
            );
        }
    }

    #[test]
    fn wait_condition_parsing_and_matching() {
        assert_eq!(
            "needs_you".parse::<WaitCondition>().expect("alias"),
            WaitCondition::Blocked
        );
        assert_eq!(
            "EXITED".parse::<WaitCondition>().expect("exited"),
            WaitCondition::Exited
        );
        assert!("bogus".parse::<WaitCondition>().is_err());

        let running = ProcessState::Running { pid: 1234 };
        let blocked_status = AgentStatus {
            state: AgentState::Blocked,
            app: Some("claude".into()),
            message: Some("Approve?".into()),
            updated_at_ms: 1000,
            attention: Some(AttentionInfo {
                reason: Some("Approve?".into()),
                choices: vec!["y".into(), "n".into()],
                since_ms: 1000,
                inferred: false,
            }),
        };
        assert!(WaitCondition::Blocked.matches(&running, &blocked_status));
        assert!(!WaitCondition::Done.matches(&running, &blocked_status));
        assert!(!WaitCondition::Exited.matches(&running, &blocked_status));

        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 2000,
        };
        assert!(WaitCondition::Exited.matches(&exited, &blocked_status));
        assert!(!WaitCondition::Blocked.matches(&exited, &blocked_status));
    }

    #[test]
    fn process_state_and_session_info_round_trip() {
        let mut labels = BTreeMap::new();
        labels.insert("env".into(), "prod".into());
        labels.insert("role".into(), "worker".into());
        let info = SessionInfo {
            id: SessionId::new("01abc123"),
            address: Some("t1".into()),
            name: Some("worker-1".into()),
            labels,
            command: vec!["claude".into(), "--print".into()],
            cwd: "/tmp/project".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1_700_000_000_000,
            process: ProcessState::Running { pid: 4242 },
            status: AgentStatus {
                state: AgentState::Working,
                app: Some("claude".into()),
                message: Some("Editing files".into()),
                updated_at_ms: 1_700_000_001_000,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-1".into()),
                team_name: Some("core".into()),
                role: TeamRole::Worker,
                parent_session_id: Some(SessionId::new("lead0001")),
                agent_session_hash: Some("sess_abc12345".into()),
                task_summary: Some("Implement F15".into()),
                worktree_path: Some("/tmp/project/.worktrees/f15".into()),
                foreground_agent: Some(AgentKind::Claude),
            },
        };

        assert!(info.process.is_running());
        assert_eq!(info.process.pid(), Some(4242));

        let encoded = serde_json::to_string(&info).expect("serialize SessionInfo");
        let decoded: SessionInfo = serde_json::from_str(&encoded).expect("deserialize SessionInfo");
        assert_eq!(decoded, info);

        for state in [
            ProcessState::Starting,
            ProcessState::Running { pid: 99 },
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 555,
            },
            ProcessState::Exited {
                exit_code: None,
                signal: Some("SIGKILL".into()),
                exited_at_ms: 777,
            },
        ] {
            let s = serde_json::to_string(&state).expect("serialize ProcessState");
            let back: ProcessState = serde_json::from_str(&s).expect("deserialize ProcessState");
            assert_eq!(back, state);
        }
    }

    #[test]
    fn agent_kind_and_team_role_serde_round_trip_and_compat() {
        let cases = [
            ("agy", AgentKind::Agy, "\"agy\""),
            ("AGY", AgentKind::Agy, "\"agy\""),
            ("Claude", AgentKind::Claude, "\"claude\""),
            ("CODEX", AgentKind::Codex, "\"codex\""),
            ("grok", AgentKind::Grok, "\"grok\""),
            ("Gemini", AgentKind::Gemini, "\"gemini\""),
            ("CURSOR", AgentKind::Cursor, "\"cursor\""),
            ("OpenCode", AgentKind::Opencode, "\"opencode\""),
            ("shell", AgentKind::Shell, "\"shell\""),
            ("Aider", AgentKind::Custom("aider".into()), "\"aider\""),
            (
                "my-agent_1",
                AgentKind::Custom("my-agent_1".into()),
                "\"my-agent_1\"",
            ),
        ];

        for (raw, expected, expected_json) in cases {
            let parsed: AgentKind = raw.parse().expect("valid agent kind");
            assert_eq!(parsed, expected);
            let encoded = serde_json::to_string(&parsed).expect("serialize AgentKind");
            assert_eq!(encoded, expected_json);
            let decoded: AgentKind = serde_json::from_str(&encoded).expect("deserialize AgentKind");
            assert_eq!(decoded, expected);
        }

        for bad in ["", "   "] {
            assert!(bad.parse::<AgentKind>().is_err());
            let q = serde_json::to_string(bad).expect("quote");
            assert!(serde_json::from_str::<AgentKind>(&q).is_err());
        }

        for (raw, expected) in [
            ("solo", TeamRole::Solo),
            ("SOLO", TeamRole::Solo),
            ("lead", TeamRole::Lead),
            ("Lead", TeamRole::Lead),
            ("worker", TeamRole::Worker),
            ("WORKER", TeamRole::Worker),
        ] {
            let parsed: TeamRole = raw.parse().expect("valid team role");
            assert_eq!(parsed, expected);
            let encoded = serde_json::to_string(&parsed).expect("serialize TeamRole");
            let decoded: TeamRole = serde_json::from_str(&encoded).expect("deserialize TeamRole");
            assert_eq!(decoded, expected);
        }
        assert!("manager".parse::<TeamRole>().is_err());

        // Legacy SessionInfo payload without `meta` must deserialize with default SessionMeta.
        let legacy_json = serde_json::json!({
            "id": "old00001",
            "command": ["zsh"],
            "cwd": "/tmp",
            "cols": 120,
            "rows": 36,
            "created_at_ms": 100,
            "process": { "kind": "running", "pid": 10 },
            "status": { "state": "idle", "updated_at_ms": 100 }
        });
        let legacy: SessionInfo =
            serde_json::from_value(legacy_json).expect("legacy SessionInfo must deserialize");
        assert_eq!(legacy.address, None);
        assert!(legacy.labels.is_empty());
        assert_eq!(legacy.meta, SessionMeta::default());
        assert_eq!(legacy.meta.role, TeamRole::Solo);
        assert_eq!(legacy.status.attention, None);
        let legacy_encoded = serde_json::to_string(&legacy).expect("serialize legacy SessionInfo");
        assert!(!legacy_encoded.contains("\"address\""));
        assert!(!legacy_encoded.contains("\"labels\""));
    }

    #[test]
    fn attention_info_serde_round_trip_and_backwards_compat() {
        // Legacy AgentStatus without `attention` deserializes cleanly with `attention: None`.
        let legacy_status: AgentStatus = serde_json::from_value(serde_json::json!({
            "state": "blocked",
            "app": "claude",
            "message": "Approve?",
            "updated_at_ms": 12345
        }))
        .expect("legacy AgentStatus without attention");
        assert_eq!(legacy_status.state, AgentState::Blocked);
        assert_eq!(legacy_status.attention, None);

        // `attention: None` is omitted during serialization.
        let encoded_none = serde_json::to_string(&legacy_status).expect("serialize without attn");
        assert!(!encoded_none.contains("attention"));

        // Minimal AttentionInfo (only since_ms) defaults reason=None, choices=[], inferred=false.
        let minimal: AttentionInfo = serde_json::from_value(serde_json::json!({
            "since_ms": 9999
        }))
        .expect("minimal AttentionInfo");
        assert_eq!(minimal.reason, None);
        assert!(minimal.choices.is_empty());
        assert_eq!(minimal.since_ms, 9999);
        assert!(!minimal.inferred);
        let encoded_min = serde_json::to_string(&minimal).expect("serialize minimal");
        assert!(!encoded_min.contains("reason"));
        assert!(!encoded_min.contains("choices"));

        // Full AttentionInfo with choices and inferred=true round-trips faithfully.
        let full = AgentStatus {
            state: AgentState::Blocked,
            app: Some("codex".into()),
            message: Some("Proceed with migration? [y/N]".into()),
            updated_at_ms: 55_000,
            attention: Some(AttentionInfo {
                reason: Some("Proceed with migration? [y/N]".into()),
                choices: vec!["y".into(), "n".into()],
                since_ms: 50_000,
                inferred: true,
            }),
        };
        let encoded = serde_json::to_string(&full).expect("serialize full AgentStatus");
        let decoded: AgentStatus =
            serde_json::from_str(&encoded).expect("deserialize full AgentStatus");
        assert_eq!(decoded, full);
    }

    #[test]
    fn delivery_status_serde_round_trip() {
        let cases = [
            (DeliveryStatus::Sent, "\"sent\"", "sent"),
            (DeliveryStatus::Queued, "\"queued\"", "queued"),
            (DeliveryStatus::TimedOut, "\"timed_out\"", "timed_out"),
            (DeliveryStatus::Cancelled, "\"cancelled\"", "cancelled"),
            (
                DeliveryStatus::BlockedRefused,
                "\"blocked_refused\"",
                "blocked_refused",
            ),
            (
                DeliveryStatus::DuplicateIgnored,
                "\"duplicate_ignored\"",
                "duplicate_ignored",
            ),
        ];

        for (status, expected_json, expected_str) in cases {
            assert_eq!(status.as_str(), expected_str);
            assert_eq!(status.to_string(), expected_str);
            let encoded = serde_json::to_string(&status).expect("serialize DeliveryStatus");
            assert_eq!(encoded, expected_json);
            let decoded: DeliveryStatus =
                serde_json::from_str(&encoded).expect("deserialize DeliveryStatus");
            assert_eq!(decoded, status);
        }
    }

    #[test]
    fn supervise_mode_status_and_interrupt_types_round_trip() {
        for (raw, expected) in [
            ("all", SuperviseMode::All),
            ("ALL", SuperviseMode::All),
            ("any", SuperviseMode::Any),
            (" Any ", SuperviseMode::Any),
        ] {
            let parsed: SuperviseMode = raw.parse().expect("valid supervise mode");
            assert_eq!(parsed, expected);
            let encoded = serde_json::to_string(&parsed).expect("serialize SuperviseMode");
            let decoded: SuperviseMode =
                serde_json::from_str(&encoded).expect("deserialize SuperviseMode");
            assert_eq!(decoded, expected);
        }
        assert!("some".parse::<SuperviseMode>().is_err());

        for (status, expected_str) in [
            (SuperviseStatus::Completed, "completed"),
            (SuperviseStatus::Failed, "failed"),
            (SuperviseStatus::NeedsYou, "needs_you"),
            (SuperviseStatus::OutputMatched, "output_matched"),
            (SuperviseStatus::TimedOut, "timed_out"),
            (SuperviseStatus::Interrupted, "interrupted"),
        ] {
            assert_eq!(status.as_str(), expected_str);
            assert_eq!(status.to_string(), expected_str);
            let encoded = serde_json::to_string(&status).expect("serialize SuperviseStatus");
            let decoded: SuperviseStatus =
                serde_json::from_str(&encoded).expect("deserialize SuperviseStatus");
            assert_eq!(decoded, status);
        }

        for (action, expected_str) in [
            (InterruptAction::AlreadyExited, "already_exited"),
            (InterruptAction::SignalledSigterm, "signalled_sigterm"),
            (InterruptAction::EscalatedSigkill, "escalated_sigkill"),
            (InterruptAction::NotSignalled, "not_signalled"),
            (InterruptAction::Failed, "failed"),
        ] {
            assert_eq!(action.as_str(), expected_str);
            assert_eq!(action.to_string(), expected_str);
            let encoded = serde_json::to_string(&action).expect("serialize InterruptAction");
            let decoded: InterruptAction =
                serde_json::from_str(&encoded).expect("deserialize InterruptAction");
            assert_eq!(decoded, action);
        }

        let report = InterruptReport {
            requested: true,
            all_terminated: true,
            children: vec![ChildInterruptResult {
                session_id: SessionId::new("c1"),
                address: Some("t2".into()),
                name: Some("worker-1".into()),
                action: InterruptAction::SignalledSigterm,
                verified_terminated: true,
                process_group_alive: false,
                exit_code: None,
                signal: Some("SIGTERM".into()),
                error: None,
            }],
        };
        let encoded = serde_json::to_string(&report).expect("serialize InterruptReport");
        let decoded: InterruptReport =
            serde_json::from_str(&encoded).expect("deserialize InterruptReport");
        assert_eq!(decoded, report);
    }
}

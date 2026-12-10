//! Core domain DTOs shared across daemon, CLI, UI clients, and tests.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, de};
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

/// Complete metadata snapshot of a managed session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Unique session identifier.
    pub id: SessionId,
    /// Optional human-readable unique session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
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
        let info = SessionInfo {
            id: SessionId::new("01abc123"),
            name: Some("worker-1".into()),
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
}

//! Daemon event types published over `events.subscribe` / `events.notification`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::types::{AgentStatus, SessionId, SessionInfo, SessionMeta};

/// Real-time lifecycle and semantic status events emitted by `wells-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum DaemonEvent {
    /// A new PTY session was spawned.
    SessionSpawned {
        /// Initial metadata snapshot of the spawned session.
        session: SessionInfo,
        /// UNIX epoch timestamp in milliseconds when the event was emitted.
        timestamp_ms: u64,
    },
    /// A session's semantic agent status changed (via OSC 7501 or `wells report`).
    SessionStatusChanged {
        /// Target session identifier.
        session_id: SessionId,
        /// Optional human-readable session name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Status before the transition.
        previous: AgentStatus,
        /// Status after the transition.
        current: AgentStatus,
        /// UNIX epoch timestamp in milliseconds when the event was emitted.
        timestamp_ms: u64,
    },
    /// A session's agent identity, team metadata, task summary, labels, or native session hash changed.
    SessionMetaUpdated {
        /// Target session identifier.
        session_id: SessionId,
        /// Optional human-readable session name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Updated session metadata snapshot.
        meta: SessionMeta,
        /// Updated full label map when labels changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        labels: Option<BTreeMap<String, String>>,
        /// UNIX epoch timestamp in milliseconds when the event was emitted.
        timestamp_ms: u64,
    },
    /// A session's underlying PTY child process exited.
    SessionExited {
        /// Target session identifier.
        session_id: SessionId,
        /// Optional human-readable session name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Exit code if the child exited normally.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Signal name if terminated by a signal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        /// UNIX epoch timestamp in milliseconds when the event was emitted.
        timestamp_ms: u64,
    },
    /// A session record was removed from the daemon registry.
    SessionRemoved {
        /// Removed session identifier.
        session_id: SessionId,
        /// Optional human-readable session name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// UNIX epoch timestamp in milliseconds when the event was emitted.
        timestamp_ms: u64,
    },
}

impl DaemonEvent {
    /// Returns the session ID associated with this event.
    pub fn session_id(&self) -> &SessionId {
        match self {
            Self::SessionSpawned { session, .. } => &session.id,
            Self::SessionStatusChanged { session_id, .. }
            | Self::SessionMetaUpdated { session_id, .. }
            | Self::SessionExited { session_id, .. }
            | Self::SessionRemoved { session_id, .. } => session_id,
        }
    }

    /// Returns the canonical snake_case event tag name.
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::SessionSpawned { .. } => "session_spawned",
            Self::SessionStatusChanged { .. } => "session_status_changed",
            Self::SessionMetaUpdated { .. } => "session_meta_updated",
            Self::SessionExited { .. } => "session_exited",
            Self::SessionRemoved { .. } => "session_removed",
        }
    }

    /// Returns the UNIX epoch timestamp in milliseconds when the event occurred.
    pub fn timestamp_ms(&self) -> u64 {
        match self {
            Self::SessionSpawned { timestamp_ms, .. }
            | Self::SessionStatusChanged { timestamp_ms, .. }
            | Self::SessionMetaUpdated { timestamp_ms, .. }
            | Self::SessionExited { timestamp_ms, .. }
            | Self::SessionRemoved { timestamp_ms, .. } => *timestamp_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AgentState, DEFAULT_COLS, DEFAULT_ROWS, ProcessState};

    fn sample_session() -> SessionInfo {
        SessionInfo {
            id: SessionId::new("s-01"),
            address: Some("t1".into()),
            name: Some("agent-1".into()),
            labels: BTreeMap::new(),
            command: vec!["zsh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 100,
            process: ProcessState::Running { pid: 500 },
            status: AgentStatus {
                state: AgentState::Idle,
                app: None,
                message: None,
                updated_at_ms: 100,
                attention: None,
            },
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn all_daemon_event_variants_round_trip() {
        let events = [
            DaemonEvent::SessionSpawned {
                session: sample_session(),
                timestamp_ms: 101,
            },
            DaemonEvent::SessionStatusChanged {
                session_id: SessionId::new("s-01"),
                name: Some("agent-1".into()),
                previous: AgentStatus {
                    state: AgentState::Working,
                    app: Some("claude".into()),
                    message: None,
                    updated_at_ms: 150,
                    attention: None,
                },
                current: AgentStatus {
                    state: AgentState::Blocked,
                    app: Some("claude".into()),
                    message: Some("Approve command?".into()),
                    updated_at_ms: 200,
                    attention: None,
                },
                timestamp_ms: 200,
            },
            DaemonEvent::SessionMetaUpdated {
                session_id: SessionId::new("s-01"),
                name: Some("agent-1".into()),
                meta: SessionMeta {
                    agent_kind: Some(crate::types::AgentKind::Claude),
                    agent_session_hash: Some("sess_987654".into()),
                    ..SessionMeta::default()
                },
                labels: Some(BTreeMap::from([("env".into(), "dev".into())])),
                timestamp_ms: 250,
            },
            DaemonEvent::SessionExited {
                session_id: SessionId::new("s-01"),
                name: Some("agent-1".into()),
                exit_code: Some(0),
                signal: None,
                timestamp_ms: 300,
            },
            DaemonEvent::SessionRemoved {
                session_id: SessionId::new("s-01"),
                name: None,
                timestamp_ms: 400,
            },
        ];

        let expected_names = [
            "session_spawned",
            "session_status_changed",
            "session_meta_updated",
            "session_exited",
            "session_removed",
        ];

        for (event, expected_name) in events.into_iter().zip(expected_names) {
            assert_eq!(event.event_name(), expected_name);
            assert_eq!(event.session_id().as_str(), "s-01");
            assert!(event.timestamp_ms() > 0);

            let encoded = serde_json::to_string(&event).expect("serialize DaemonEvent");
            assert!(encoded.contains(&format!("\"event\":\"{expected_name}\"")));
            let decoded: DaemonEvent =
                serde_json::from_str(&encoded).expect("deserialize DaemonEvent");
            assert_eq!(decoded, event);
        }
    }
}

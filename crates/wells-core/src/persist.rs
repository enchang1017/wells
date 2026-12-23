//! Durable per-session metadata snapshots and chronological audit trails under the state dir.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use wells_protocol::{
    AgentState, AgentStatus, DaemonEvent, JsonRpcError, ProcessState, SessionId, SessionInfo,
    SessionMeta,
};

use crate::adapters::AgentRegistry;
use crate::error::CoreError;
use crate::pid::is_process_alive;
use crate::session::{
    TargetCandidate, TargetLookupPolicy, parse_short_address, resolve_target_candidates,
};
use crate::statefile::{is_temp_state_file, read_json, write_json_atomic};

/// Current on-disk [`SessionRecord`] schema version (readers remain compatible with v1).
pub const SESSION_RECORD_SCHEMA_VERSION: u32 = 2;

/// Maximum number of audit entries retained per session record.
pub const MAX_RECORD_EVENTS: usize = 1000;

/// Sub-directory of the state dir holding one `<session_id>.json` record per session.
pub const SESSIONS_DIR_NAME: &str = "sessions";

/// Reason attached to `lost` entries written when a daemon restart finds unfinished records.
pub const LOST_ON_RESTART_REASON: &str = "daemon restarted before the session exit was recorded";

/// Lifecycle or status transition captured in a session audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuditKind {
    /// PTY session was spawned.
    Spawned {
        /// Child PID at spawn time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// Semantic agent status transition (OSC 7501 or `wells report`).
    StatusChanged {
        /// State before the transition.
        from: AgentState,
        /// State after the transition.
        to: AgentState,
        /// Reporting application after the transition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// Status message after the transition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Session metadata (agent kind, team/role, task summary, or native session hash) changed.
    MetaUpdated {
        /// Updated metadata snapshot.
        meta: SessionMeta,
    },
    /// PTY child process exited.
    Exited {
        /// Exit code if the child exited normally.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Signal name if terminated by a signal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
    /// Session was removed from the daemon registry.
    Removed,
    /// Session outcome is unknown because the owning daemon went away first.
    Lost {
        /// Human-readable explanation.
        reason: String,
    },
}

impl AuditKind {
    /// Canonical snake_case name of this entry kind.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Spawned { .. } => "spawned",
            Self::StatusChanged { .. } => "status_changed",
            Self::MetaUpdated { .. } => "meta_updated",
            Self::Exited { .. } => "exited",
            Self::Removed => "removed",
            Self::Lost { .. } => "lost",
        }
    }
}

/// Timestamped audit trail entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// UNIX epoch timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// What happened.
    #[serde(flatten)]
    pub kind: AuditKind,
}

/// Persisted metadata snapshot and audit trail for one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Session identifier.
    pub id: SessionId,
    /// Monotonic short terminal address (e.g., `"t1"`, `"t2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Arbitrary `key=value` labels attached to this session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Command and arguments.
    pub command: Vec<String>,
    /// Working directory.
    pub cwd: String,
    /// PID of the daemon process that owns this session (used during restart reconciliation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_pid: Option<u32>,
    /// Creation timestamp in milliseconds.
    pub created_at_ms: u64,
    /// Latest known process state (includes final exit code once exited).
    pub process: ProcessState,
    /// Latest known semantic agent status.
    pub status: AgentStatus,
    /// Cross-vendor agent identity, team hierarchy, and vendor-native session hash metadata.
    #[serde(default)]
    pub meta: SessionMeta,
    /// Computed native resume command synthesized when an `agent_session_hash` is bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_resume_command: Option<Vec<String>>,
    /// Removal timestamp, if removed from the daemon registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at_ms: Option<u64>,
    /// First meaningful submitted input line, used as a title when `name` is unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_title: Option<String>,
    /// Chronological audit entries.
    pub events: Vec<AuditEntry>,
    /// Number of middle entries discarded to respect [`MAX_RECORD_EVENTS`].
    #[serde(default)]
    pub dropped_events: u64,
}

impl SessionRecord {
    /// Builds the initial record for a freshly spawned session.
    pub fn from_spawn(session: &SessionInfo, timestamp_ms: u64) -> Self {
        Self::from_spawn_with_daemon(session, timestamp_ms, None)
    }

    /// Builds the initial record for a freshly spawned session stamped with its owning daemon PID.
    pub fn from_spawn_with_daemon(
        session: &SessionInfo,
        timestamp_ms: u64,
        daemon_pid: Option<u32>,
    ) -> Self {
        let last_resume_command = compute_last_resume_command(&session.meta, &session.command);
        Self {
            schema_version: SESSION_RECORD_SCHEMA_VERSION,
            id: session.id.clone(),
            address: session.address.clone(),
            name: session.name.clone(),
            labels: session.labels.clone(),
            command: session.command.clone(),
            cwd: session.cwd.clone(),
            daemon_pid,
            created_at_ms: session.created_at_ms,
            process: session.process.clone(),
            status: session.status.clone(),
            meta: session.meta.clone(),
            last_resume_command,
            removed_at_ms: None,
            auto_title: None,
            events: vec![AuditEntry {
                timestamp_ms,
                kind: AuditKind::Spawned {
                    pid: session.process.pid(),
                },
            }],
            dropped_events: 0,
        }
    }

    /// Returns a new record with `event` applied. Events for other sessions return a clone.
    pub fn apply(&self, event: &DaemonEvent) -> Self {
        if event.session_id() != &self.id {
            return self.clone();
        }
        match event {
            DaemonEvent::SessionSpawned { .. } => self.clone(),
            DaemonEvent::SessionStatusChanged {
                previous,
                current,
                timestamp_ms,
                ..
            } => Self {
                status: current.clone(),
                ..self.clone()
            }
            .with_entry(AuditEntry {
                timestamp_ms: *timestamp_ms,
                kind: AuditKind::StatusChanged {
                    from: previous.state,
                    to: current.state,
                    app: current.app.clone(),
                    message: current.message.clone(),
                },
            }),
            DaemonEvent::SessionMetaUpdated {
                meta,
                labels,
                timestamp_ms,
                ..
            } => {
                let last_resume_command = compute_last_resume_command(meta, &self.command);
                let next_labels = labels.clone().unwrap_or_else(|| self.labels.clone());
                Self {
                    meta: meta.clone(),
                    labels: next_labels,
                    last_resume_command,
                    ..self.clone()
                }
                .with_entry(AuditEntry {
                    timestamp_ms: *timestamp_ms,
                    kind: AuditKind::MetaUpdated { meta: meta.clone() },
                })
            }
            DaemonEvent::SessionExited {
                exit_code,
                signal,
                timestamp_ms,
                ..
            } => Self {
                process: ProcessState::Exited {
                    exit_code: *exit_code,
                    signal: signal.clone(),
                    exited_at_ms: *timestamp_ms,
                },
                ..self.clone()
            }
            .with_entry(AuditEntry {
                timestamp_ms: *timestamp_ms,
                kind: AuditKind::Exited {
                    exit_code: *exit_code,
                    signal: signal.clone(),
                },
            }),
            DaemonEvent::SessionRemoved { timestamp_ms, .. } => Self {
                removed_at_ms: Some(*timestamp_ms),
                ..self.clone()
            }
            .with_entry(AuditEntry {
                timestamp_ms: *timestamp_ms,
                kind: AuditKind::Removed,
            }),
        }
    }

    /// Returns a new record marked exited-with-unknown-outcome plus a `lost` entry.
    pub fn mark_lost(&self, timestamp_ms: u64, reason: &str) -> Self {
        Self {
            process: ProcessState::Exited {
                exit_code: None,
                signal: None,
                exited_at_ms: timestamp_ms,
            },
            ..self.clone()
        }
        .with_entry(AuditEntry {
            timestamp_ms,
            kind: AuditKind::Lost {
                reason: reason.to_owned(),
            },
        })
    }

    /// Returns `true` once the process exit (or loss) has been recorded.
    pub fn is_finished(&self) -> bool {
        self.process.is_exited()
    }

    /// Iterates the semantic status transitions in chronological order.
    pub fn status_history(&self) -> impl Iterator<Item = &AuditEntry> {
        self.events
            .iter()
            .filter(|entry| matches!(entry.kind, AuditKind::StatusChanged { .. }))
    }

    fn with_entry(self, entry: AuditEntry) -> Self {
        let mut events = self.events;
        events.push(entry);
        let (events, dropped) = cap_events(events, MAX_RECORD_EVENTS);
        Self {
            events,
            dropped_events: self.dropped_events + dropped,
            ..self
        }
    }
}

/// Computes the native resume command for `meta` + `command` when an `agent_session_hash` is set.
fn compute_last_resume_command(meta: &SessionMeta, command: &[String]) -> Option<Vec<String>> {
    let hash = meta
        .agent_session_hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())?;
    let registry = AgentRegistry::load_default();
    Some(registry.build_resume_command_for(meta.agent_kind.as_ref(), command, Some(hash)))
}

/// Keeps the first entry and the newest `max - 1` entries, returning the number discarded.
fn cap_events(events: Vec<AuditEntry>, max: usize) -> (Vec<AuditEntry>, u64) {
    if events.len() <= max || max == 0 {
        return (events, 0);
    }
    let excess = events.len() - max;
    let kept = events
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| *idx == 0 || *idx > excess)
        .map(|(_, entry)| entry)
        .collect();
    (kept, excess as u64)
}

/// Returns `<state_dir>/sessions`.
pub fn sessions_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(SESSIONS_DIR_NAME)
}

/// Returns the record path for `id`, rejecting IDs that are unsafe as file names.
pub fn record_path(state_dir: &Path, id: &SessionId) -> Result<PathBuf, CoreError> {
    let raw = id.as_str();
    let safe = !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !safe {
        return Err(CoreError::UnsafeSessionId { id: raw.to_owned() });
    }
    Ok(sessions_dir(state_dir).join(format!("{raw}.json")))
}

/// Result of scanning the sessions directory.
#[derive(Debug, Default)]
pub struct RecordScan {
    /// Successfully decoded records ordered by creation time (oldest first).
    pub records: Vec<SessionRecord>,
    /// Files that could not be decoded, with the reason.
    pub invalid: Vec<(PathBuf, String)>,
}

/// Loads every persisted session record under `<state_dir>/sessions`.
pub fn scan_records(state_dir: &Path) -> Result<RecordScan, CoreError> {
    let dir = sessions_dir(state_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(RecordScan::default()),
        Err(err) => return Err(err.into()),
    };

    let mut scan = RecordScan::default();
    for entry in entries {
        let path = entry?.path();
        let is_json = path.extension().is_some_and(|ext| ext == "json");
        if !is_json || is_temp_state_file(&path) {
            continue;
        }
        match read_json::<SessionRecord>(&path) {
            Ok(Some(record)) => scan.records.push(record),
            Ok(None) => {}
            Err(err) => scan.invalid.push((path, err.to_string())),
        }
    }
    scan.records
        .sort_by(|a, b| (a.created_at_ms, &a.id).cmp(&(b.created_at_ms, &b.id)));
    Ok(scan)
}

/// Resolves `target` (short address, exact name, exact ID, or unique ID prefix, with optional
/// `local:` prefix) among persisted records.
///
/// When several records share a name (a name reused after removal), the newest wins.
pub fn resolve_record<'a>(
    records: &'a [SessionRecord],
    target: &str,
) -> Result<&'a SessionRecord, JsonRpcError> {
    let mut newest_first: Vec<&SessionRecord> = records.iter().collect();
    newest_first.sort_by(|a, b| (b.created_at_ms, &b.id).cmp(&(a.created_at_ms, &a.id)));
    let id = resolve_target_candidates(
        newest_first.iter().map(|r| TargetCandidate {
            id: &r.id,
            address: r.address.as_deref(),
            name: r.name.as_deref(),
            is_exited: r.process.is_exited(),
        }),
        target,
        TargetLookupPolicy::HistoryNewest,
    )?;
    newest_first
        .into_iter()
        .find(|record| record.id == id)
        .ok_or_else(|| JsonRpcError::session_not_found(target))
}

/// Daemon-side writer that keeps live session records in memory and persists every event.
pub struct SessionStore {
    state_dir: PathBuf,
    daemon_pid: u32,
    max_short_address: u64,
    live: Mutex<HashMap<SessionId, SessionRecord>>,
}

impl SessionStore {
    /// Opens the store, creating `<state_dir>/sessions` (mode `0700`) and reconciling records left
    /// unfinished by dead daemons. Records whose owning process is still alive are left untouched,
    /// and individual unreadable/mismatched/unwritable records are skipped with a warning instead of
    /// disabling persistence for the daemon.
    pub fn open(state_dir: &Path, now_ms: u64) -> Result<(Self, usize), CoreError> {
        Self::open_with_owner(state_dir, now_ms, std::process::id(), is_process_alive)
    }

    /// Opens the store with an explicit `daemon_pid` and process-liveness predicate (for tests).
    pub fn open_with_owner<F>(
        state_dir: &Path,
        now_ms: u64,
        daemon_pid: u32,
        mut is_alive: F,
    ) -> Result<(Self, usize), CoreError>
    where
        F: FnMut(u32) -> bool,
    {
        let dir = sessions_dir(state_dir);
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;

        let entries = fs::read_dir(&dir)?;
        let mut reconciled = 0;
        let mut max_short_address = 0u64;

        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(err) => {
                    eprintln!("warning: skipping unreadable entry in {dir:?}: {err}");
                    continue;
                }
            };
            let is_json = path.extension().is_some_and(|ext| ext == "json");
            if !is_json || is_temp_state_file(&path) {
                continue;
            }
            let record = match read_json::<SessionRecord>(&path) {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(err) => {
                    eprintln!("warning: skipping corrupt session record {path:?}: {err}");
                    continue;
                }
            };
            if let Some(n) = record.address.as_deref().and_then(parse_short_address) {
                max_short_address = max_short_address.max(n);
            }
            if record.is_finished() {
                continue;
            }

            let expected_path = match record_path(state_dir, &record.id) {
                Ok(expected) => expected,
                Err(err) => {
                    eprintln!("warning: skipping session record {path:?} with unsafe id: {err}");
                    continue;
                }
            };
            if expected_path != path {
                eprintln!(
                    "warning: skipping session record {path:?} whose filename does not match json id {:?}",
                    record.id
                );
                continue;
            }

            if is_record_owner_alive(&record, daemon_pid, &mut is_alive) {
                continue;
            }

            let lost = record.mark_lost(now_ms, LOST_ON_RESTART_REASON);
            match write_json_atomic(&expected_path, &lost) {
                Ok(()) => reconciled += 1,
                Err(err) => {
                    eprintln!(
                        "warning: failed to mark unfinished session record {expected_path:?} as lost: {err}"
                    );
                }
            }
        }

        let store = Self {
            state_dir: state_dir.to_path_buf(),
            daemon_pid,
            max_short_address,
            live: Mutex::new(HashMap::new()),
        };
        Ok((store, reconciled))
    }

    /// Returns the state directory backing this store.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Returns the highest numeric short terminal address observed in persisted records at open
    /// time (e.g., `3` if `"t3"` existed on disk), or `0` when none were present.
    pub fn max_short_address(&self) -> u64 {
        self.max_short_address
    }

    /// Applies `event` to the matching live record and atomically persists the result.
    ///
    /// Events for sessions the store has never seen spawn are ignored. If atomic persistence fails,
    /// the in-memory `live` state is left untouched.
    pub fn record_event(&self, event: &DaemonEvent) -> Result<(), CoreError> {
        let mut live = self.live.lock().expect("session store mutex poisoned");
        let id = event.session_id().clone();
        let next = match (event, live.get(&id)) {
            (
                DaemonEvent::SessionSpawned {
                    session,
                    timestamp_ms,
                },
                _,
            ) => {
                SessionRecord::from_spawn_with_daemon(session, *timestamp_ms, Some(self.daemon_pid))
            }
            (_, Some(current)) => current.apply(event),
            (_, None) => return Ok(()),
        };
        let path = record_path(&self.state_dir, &id)?;
        write_json_atomic(&path, &next)?;
        if matches!(event, DaemonEvent::SessionRemoved { .. }) {
            live.remove(&id);
        } else {
            live.insert(id, next);
        }
        Ok(())
    }

    /// Persists `title` as the automatic title of live session `id` once; later calls, unknown
    /// sessions, and blank titles are ignored. Returns `true` when the record was updated.
    pub fn set_auto_title(&self, id: &SessionId, title: &str) -> Result<bool, CoreError> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(false);
        }
        let mut live = self.live.lock().expect("session store mutex poisoned");
        let Some(current) = live.get(id).filter(|record| record.auto_title.is_none()) else {
            return Ok(false);
        };
        let next = SessionRecord {
            auto_title: Some(title.to_owned()),
            ..current.clone()
        };
        write_json_atomic(&record_path(&self.state_dir, id)?, &next)?;
        live.insert(id.clone(), next);
        Ok(true)
    }
}

/// Returns `true` when an unfinished record still belongs to a live owning process.
///
/// - When `daemon_pid` is recorded (normal F11 records): checks whether that daemon PID is a
///   *different* live process (`owner != current_daemon_pid && is_alive(owner)`). This preserves
///   active sessions of another running daemon sharing `state_dir` while still marking records
///   `lost` when the previous daemon crashed (even if an orphaned PTY child is still alive) or
///   when a test reopens a store in the same process.
/// - For legacy records without `daemon_pid`: falls back to checking `record.process.pid()`.
fn is_record_owner_alive<F>(
    record: &SessionRecord,
    current_daemon_pid: u32,
    is_alive: &mut F,
) -> bool
where
    F: FnMut(u32) -> bool,
{
    if let Some(owner_pid) = record.daemon_pid {
        return owner_pid != current_daemon_pid && is_alive(owner_pid);
    }
    record.process.pid().is_some_and(is_alive)
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;

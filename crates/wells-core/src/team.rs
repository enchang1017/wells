//! Cross-agent team persistence, mailbox audit log, hierarchy builder, recipes,
//! session history queries, native session/team revival, handoff formatting, and
//! git worktree isolation (ADR-0011).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wells_protocol::{
    AgentKind, AgentStatus, ProcessState, SessionId, SessionInfo, SessionSpawnParams, TeamRole,
};

use crate::adapters::AgentRegistry;
use crate::error::CoreError;
use crate::paths::RuntimePaths;
use crate::persist::{SessionRecord, scan_records};
use crate::statefile::{is_temp_state_file, read_json, write_json_atomic};

/// Current on-disk schema version for [`TeamRecord`].
pub const TEAM_RECORD_SCHEMA_VERSION: u32 = 1;

/// Sub-directory under `<state_dir>` storing team records and mailbox logs.
pub const TEAMS_DIR_NAME: &str = "teams";

/// Environment variable overriding the directory containing Team Recipe JSON files
/// (defaults to `~/.config/wells/teams`).
pub const ENV_WELLS_TEAMS_CONFIG_DIR: &str = "WELLS_TEAMS_CONFIG_DIR";

/// Default number of trailing VT100 lines captured during a team handoff.
pub const DEFAULT_HANDOFF_LINES: usize = 40;

const MAX_TEAM_ID_LEN: usize = 128;

static TEAM_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns `<state_dir>/teams`.
pub fn teams_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(TEAMS_DIR_NAME)
}

/// Validates that `team_id` contains only safe filename characters (`[A-Za-z0-9_-]`)
/// so path traversal or separator injection is impossible.
pub fn validate_team_id(team_id: &str) -> Result<(), CoreError> {
    let safe = !team_id.is_empty()
        && team_id.len() <= MAX_TEAM_ID_LEN
        && team_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !safe {
        return Err(CoreError::UnsafeTeamId {
            id: team_id.to_owned(),
        });
    }
    Ok(())
}

/// Returns `<state_dir>/teams/<team_id>.json` after validating `team_id`.
pub fn team_record_path(state_dir: &Path, team_id: &str) -> Result<PathBuf, CoreError> {
    validate_team_id(team_id)?;
    Ok(teams_dir(state_dir).join(format!("{team_id}.json")))
}

/// Returns `<state_dir>/teams/<team_id>.messages.jsonl` after validating `team_id`.
pub fn team_messages_path(state_dir: &Path, team_id: &str) -> Result<PathBuf, CoreError> {
    validate_team_id(team_id)?;
    Ok(teams_dir(state_dir).join(format!("{team_id}.messages.jsonl")))
}

/// Converts a human-readable team or member name into a safe lowercase slug (`[a-z0-9-]`).
pub fn slugify_team_component(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else if trimmed.len() > 32 {
        trimmed[..32].trim_end_matches('-').to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Generates a unique, filesystem-safe team ID incorporating a readable slug of `name`.
pub fn generate_team_id(name: &str) -> String {
    let slug = slugify_team_component(name, "team");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = TEAM_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());

    let mut x = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ pid.rotate_left(17);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;

    format!("{slug}-{:06x}", (x as u32) & 0x00FF_FFFF)
}

/// Returns the current UNIX epoch timestamp in milliseconds.
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Durable team definition stored atomically at `<state_dir>/teams/<team_id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRecord {
    /// On-disk schema version.
    #[serde(default = "default_team_schema_version")]
    pub schema_version: u32,
    /// Stable unique team identifier (safe filename `[A-Za-z0-9_-]`).
    pub team_id: String,
    /// Human-readable team name.
    pub name: String,
    /// Optional current Team Lead session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_session_id: Option<SessionId>,
    /// Ordered list of member session IDs belonging to this team (includes lead when set).
    #[serde(default)]
    pub member_session_ids: Vec<SessionId>,
    /// Default working directory for team members.
    pub cwd: String,
    /// Creation timestamp in UNIX epoch milliseconds.
    pub created_at_ms: u64,
    /// Optional archive timestamp in UNIX epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at_ms: Option<u64>,
    /// Optional free-form notes about the team's mission or setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

fn default_team_schema_version() -> u32 {
    TEAM_RECORD_SCHEMA_VERSION
}

impl TeamRecord {
    /// Returns `true` if this team has been archived.
    pub fn is_archived(&self) -> bool {
        self.archived_at_ms.is_some()
    }

    /// Appends `session_id` to `member_session_ids` if not already present.
    pub fn ensure_member(&mut self, session_id: SessionId) {
        if !self.member_session_ids.contains(&session_id) {
            self.member_session_ids.push(session_id);
        }
    }

    /// Replaces `old_id` with `new_id` in-place when present (or appends `new_id` if absent),
    /// and updates `lead_session_id` if `old_id` was the lead and `preserve_lead` is `true`.
    pub fn replace_member(&mut self, old_id: &SessionId, new_id: SessionId, preserve_lead: bool) {
        if let Some(slot) = self
            .member_session_ids
            .iter_mut()
            .find(|existing| *existing == old_id)
        {
            *slot = new_id.clone();
        } else {
            self.ensure_member(new_id.clone());
        }
        // Deduplicate in case `new_id` was already present elsewhere.
        let mut seen = HashSet::new();
        self.member_session_ids.retain(|id| seen.insert(id.clone()));

        if preserve_lead && self.lead_session_id.as_ref() == Some(old_id) {
            self.lead_session_id = Some(new_id);
        }
    }
}

/// Kind of entry recorded in a team's mailbox audit log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamMessageKind {
    /// Direct message to a single team member (`wells team msg`).
    Msg,
    /// Broadcast message to all running team members (`wells team broadcast`).
    Broadcast,
    /// Structured context handoff between two team members (`wells team handoff`).
    Handoff,
}

/// Single JSONL audit entry appended to `<state_dir>/teams/<team_id>.messages.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMessage {
    /// UNIX epoch timestamp in milliseconds when the message was sent.
    pub timestamp_ms: u64,
    /// Sender display label (session name/id or `"operator"`).
    pub from: String,
    /// Recipient label (`Some(target)` for direct/handoff, `None` for broadcast).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Message kind (`msg`, `broadcast`, or `handoff`).
    pub kind: TeamMessageKind,
    /// Message text or formatted handoff payload.
    pub body: String,
}

/// Persistent file-backed store for [`TeamRecord`]s and [`TeamMessage`] mailbox logs.
#[derive(Debug, Clone)]
pub struct TeamStore {
    state_dir: PathBuf,
}

impl TeamStore {
    /// Opens a team store rooted at `state_dir`, creating `<state_dir>/teams` with mode `0700`.
    pub fn open_at(state_dir: impl Into<PathBuf>) -> Result<Self, CoreError> {
        let state_dir = state_dir.into();
        let dir = teams_dir(&state_dir);
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        Ok(Self { state_dir })
    }

    /// Opens a team store using `paths.state_dir`.
    pub fn open(paths: &RuntimePaths) -> Result<Self, CoreError> {
        Self::open_at(&paths.state_dir)
    }

    /// Returns the state directory backing this store.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Creates and atomically persists a new team record.
    pub fn create_team(
        &self,
        name: &str,
        cwd: &str,
        lead_session_id: Option<SessionId>,
        notes: Option<String>,
    ) -> Result<TeamRecord, CoreError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(CoreError::InvalidTeamConfig {
                detail: "team name must not be empty".to_owned(),
            });
        }
        let trimmed_cwd = cwd.trim();
        if trimmed_cwd.is_empty() {
            return Err(CoreError::InvalidTeamConfig {
                detail: "team working directory must not be empty".to_owned(),
            });
        }

        let mut team_id = generate_team_id(trimmed_name);
        while team_record_path(&self.state_dir, &team_id)?.exists() {
            team_id = generate_team_id(trimmed_name);
        }

        let mut member_session_ids = Vec::new();
        if let Some(ref lead) = lead_session_id {
            member_session_ids.push(lead.clone());
        }

        let record = TeamRecord {
            schema_version: TEAM_RECORD_SCHEMA_VERSION,
            team_id,
            name: trimmed_name.to_owned(),
            lead_session_id,
            member_session_ids,
            cwd: trimmed_cwd.to_owned(),
            created_at_ms: now_epoch_ms(),
            archived_at_ms: None,
            notes: notes.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
        };

        self.save(&record)?;
        Ok(record)
    }

    /// Atomically persists `record` to `<state_dir>/teams/<team_id>.json`.
    pub fn save(&self, record: &TeamRecord) -> Result<(), CoreError> {
        let path = team_record_path(&self.state_dir, &record.team_id)?;
        write_json_atomic(&path, record)
    }

    /// Removes an exact team record. Used to roll back a multi-file daemon operation before it
    /// publishes corresponding live metadata.
    pub fn remove_team(&self, team_id: &str) -> Result<(), CoreError> {
        let path = team_record_path(&self.state_dir, team_id)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Loads a team record by exact `team_id`, returning `Ok(None)` if it does not exist.
    pub fn load(&self, team_id: &str) -> Result<Option<TeamRecord>, CoreError> {
        let path = team_record_path(&self.state_dir, team_id)?;
        read_json(&path)
    }

    /// Lists persisted team records sorted newest-first.
    pub fn list_teams(&self, include_archived: bool) -> Result<Vec<TeamRecord>, CoreError> {
        let dir = teams_dir(&self.state_dir);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };

        let mut teams = Vec::new();
        for entry in entries {
            let path = entry?.path();
            let is_json = path.extension().is_some_and(|ext| ext == "json");
            if !is_json || is_temp_state_file(&path) {
                continue;
            }
            match read_json::<TeamRecord>(&path) {
                Ok(Some(record)) => {
                    if include_archived || !record.is_archived() {
                        teams.push(record);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    eprintln!("warning: skipping unreadable team record {path:?}: {err}");
                }
            }
        }

        teams.sort_by(|a, b| (b.created_at_ms, &b.team_id).cmp(&(a.created_at_ms, &a.team_id)));
        Ok(teams)
    }

    /// Finds a team by exact `team_id`, exact `name` (newest wins on name reuse), or unique
    /// `team_id` prefix.
    pub fn find_team(&self, target: &str) -> Result<TeamRecord, CoreError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(CoreError::TeamNotFound {
                target: target.to_owned(),
            });
        }

        // Fast path: exact team_id if it is a safe ID.
        if validate_team_id(trimmed).is_ok()
            && let Some(record) = self.load(trimmed)?
        {
            return Ok(record);
        }

        let all = self.list_teams(true)?;
        // 1. Exact ID match.
        if let Some(found) = all.iter().find(|t| t.team_id == trimmed) {
            return Ok(found.clone());
        }
        // 2. Exact name match (`all` is sorted newest-first, so newest wins on name reuse).
        if let Some(found) = all.iter().find(|t| t.name == trimmed) {
            return Ok(found.clone());
        }
        // 3. Unique ID prefix match.
        let mut prefix_matches: Vec<&TeamRecord> = all
            .iter()
            .filter(|t| t.team_id.starts_with(trimmed))
            .collect();
        match prefix_matches.len() {
            0 => Err(CoreError::TeamNotFound {
                target: trimmed.to_owned(),
            }),
            1 => Ok(prefix_matches.remove(0).clone()),
            _ => {
                let mut candidates: Vec<String> = prefix_matches
                    .into_iter()
                    .map(|t| t.team_id.clone())
                    .collect();
                candidates.sort();
                Err(CoreError::AmbiguousTeam {
                    target: trimmed.to_owned(),
                    candidates,
                })
            }
        }
    }

    /// Registers `session_id` as a member of `team_id` (optionally setting it as Team Lead).
    pub fn add_member(
        &self,
        team_id: &str,
        session_id: SessionId,
        set_as_lead: bool,
    ) -> Result<TeamRecord, CoreError> {
        let mut record = self.load(team_id)?.ok_or_else(|| CoreError::TeamNotFound {
            target: team_id.to_owned(),
        })?;
        record.ensure_member(session_id.clone());
        if set_as_lead {
            record.lead_session_id = Some(session_id);
        }
        record.archived_at_ms = None;
        self.save(&record)?;
        Ok(record)
    }

    /// Replaces an exited/old member ID with its revived `new_id`, preserving lead status if
    /// `preserve_lead` is `true` and `old_id` was the current lead.
    pub fn replace_member(
        &self,
        team_id: &str,
        old_id: &SessionId,
        new_id: SessionId,
        preserve_lead: bool,
    ) -> Result<TeamRecord, CoreError> {
        let mut record = self.load(team_id)?.ok_or_else(|| CoreError::TeamNotFound {
            target: team_id.to_owned(),
        })?;
        record.replace_member(old_id, new_id, preserve_lead);
        record.archived_at_ms = None;
        self.save(&record)?;
        Ok(record)
    }

    /// Marks `team_id` archived (idempotent): hidden from active lists, still revivable from history.
    pub fn archive_team(&self, team_id: &str) -> Result<TeamRecord, CoreError> {
        let mut record = self.load(team_id)?.ok_or_else(|| CoreError::TeamNotFound {
            target: team_id.to_owned(),
        })?;
        if record.archived_at_ms.is_none() {
            record.archived_at_ms = Some(now_epoch_ms());
            self.save(&record)?;
        }
        Ok(record)
    }

    /// Promotes `new_lead_id` to Team Lead for `team_id`, returning `(updated_record, previous_lead)`.
    pub fn promote_lead(
        &self,
        team_id: &str,
        new_lead_id: SessionId,
    ) -> Result<(TeamRecord, Option<SessionId>), CoreError> {
        let mut record = self.load(team_id)?.ok_or_else(|| CoreError::TeamNotFound {
            target: team_id.to_owned(),
        })?;
        let previous_lead = record.lead_session_id.clone();
        record.ensure_member(new_lead_id.clone());
        record.lead_session_id = Some(new_lead_id);
        self.save(&record)?;
        Ok((record, previous_lead))
    }

    /// Appends `message` as a single JSONL line to `<state_dir>/teams/<team_id>.messages.jsonl`.
    pub fn record_message(&self, team_id: &str, message: &TeamMessage) -> Result<(), CoreError> {
        let path = team_messages_path(&self.state_dir, team_id)?;
        let mut encoded =
            serde_json::to_string(message).map_err(|err| CoreError::InvalidStateFile {
                path: path.clone(),
                detail: format!("failed to serialize team message: {err}"),
            })?;
        encoded.push('\n');

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(encoded.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    /// Reads all mailbox messages recorded for `team_id` in chronological order.
    pub fn read_messages(&self, team_id: &str) -> Result<Vec<TeamMessage>, CoreError> {
        let path = team_messages_path(&self.state_dir, team_id)?;
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };

        let mut messages = Vec::new();
        for (line_no, line_res) in BufReader::new(file).lines().enumerate() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: TeamMessage =
                serde_json::from_str(trimmed).map_err(|err| CoreError::InvalidStateFile {
                    path: path.clone(),
                    detail: format!("line {}: {err}", line_no + 1),
                })?;
            messages.push(msg);
        }
        Ok(messages)
    }
}

/// Merged live + persisted view of a single team member session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemberSnapshot {
    /// Unique session identifier.
    pub session_id: SessionId,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `true` when this member is currently present in the live daemon registry.
    pub live: bool,
    /// Original command executed inside the PTY.
    pub command: Vec<String>,
    /// Working directory of the session.
    pub cwd: String,
    /// Creation timestamp in UNIX epoch milliseconds.
    pub created_at_ms: u64,
    /// Latest known OS process state.
    pub process: ProcessState,
    /// Latest known semantic agent status.
    pub status: AgentStatus,
    /// Coding-agent vendor / runtime kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    /// Role within the team (`lead`, `worker`, or `solo`).
    pub role: TeamRole,
    /// Optional parent session ID (e.g., Team Lead or supervising worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Vendor-native conversation/session hash for fast resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_hash: Option<String>,
    /// Synthesized native resume command when `agent_session_hash` is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_resume_command: Option<Vec<String>>,
    /// Short summary of this member's assigned task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    /// Git worktree path if spawned with `--worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

impl TeamMemberSnapshot {
    /// Returns `true` if the underlying process is currently running in the live daemon.
    pub fn is_running(&self) -> bool {
        self.live && self.process.is_running()
    }

    /// Returns a human-friendly display label (`name` if present, otherwise `session_id`).
    pub fn display_label(&self) -> &str {
        self.name.as_deref().unwrap_or(self.session_id.as_str())
    }
}

/// Complete hierarchical view of a team combining live daemon sessions and persisted history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamHierarchy {
    /// Persisted team definition.
    pub team: TeamRecord,
    /// Team Lead snapshot, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<TeamMemberSnapshot>,
    /// Ordered worker snapshots (direct lead reports and nested sub-workers).
    pub workers: Vec<TeamMemberSnapshot>,
    /// Number of currently running live members.
    pub running_count: usize,
    /// Total number of members visible in this team (lead + workers).
    pub total_count: usize,
}

impl TeamHierarchy {
    /// Merges live daemon sessions with persisted [`SessionRecord`]s for `team`.
    pub fn build(
        team: &TeamRecord,
        live_sessions: &[SessionInfo],
        persisted_records: &[SessionRecord],
        registry: &AgentRegistry,
    ) -> Self {
        let live_by_id: HashMap<&SessionId, &SessionInfo> =
            live_sessions.iter().map(|s| (&s.id, s)).collect();
        let record_by_id: HashMap<&SessionId, &SessionRecord> =
            persisted_records.iter().map(|r| (&r.id, r)).collect();

        // Collect all unique session IDs belonging to this team in deterministic order.
        let mut ordered_ids: Vec<SessionId> = Vec::new();
        let mut seen: HashSet<SessionId> = HashSet::new();
        if let Some(ref lead_id) = team.lead_session_id
            && seen.insert(lead_id.clone())
        {
            ordered_ids.push(lead_id.clone());
        }
        for member_id in &team.member_session_ids {
            if seen.insert(member_id.clone()) {
                ordered_ids.push(member_id.clone());
            }
        }
        // Also include any live session explicitly tagged with this team's ID.
        for live in live_sessions {
            if live.meta.team_id.as_deref() == Some(team.team_id.as_str())
                && seen.insert(live.id.clone())
            {
                ordered_ids.push(live.id.clone());
            }
        }

        let mut snapshots: Vec<TeamMemberSnapshot> = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            let is_recorded_lead = team.lead_session_id.as_ref() == Some(&id);
            if let Some(live) = live_by_id.get(&id) {
                let persisted = record_by_id.get(&id).copied();
                let hash = live
                    .meta
                    .agent_session_hash
                    .clone()
                    .or_else(|| persisted.and_then(|r| r.meta.agent_session_hash.clone()));
                let agent_kind = live
                    .meta
                    .agent_kind
                    .clone()
                    .or_else(|| Some(registry.detect_from_command(&live.command)));
                let last_resume_command = hash
                    .as_deref()
                    .map(|h| {
                        registry.build_resume_command_for(
                            agent_kind.as_ref(),
                            &live.command,
                            Some(h),
                        )
                    })
                    .or_else(|| persisted.and_then(|r| r.last_resume_command.clone()));

                snapshots.push(TeamMemberSnapshot {
                    session_id: live.id.clone(),
                    name: live.name.clone(),
                    live: true,
                    command: live.command.clone(),
                    cwd: live.cwd.clone(),
                    created_at_ms: live.created_at_ms,
                    process: live.process.clone(),
                    status: live.status.clone(),
                    agent_kind,
                    role: if is_recorded_lead {
                        TeamRole::Lead
                    } else if live.meta.role == TeamRole::Solo {
                        TeamRole::Worker
                    } else {
                        live.meta.role
                    },
                    parent_session_id: live.meta.parent_session_id.clone(),
                    agent_session_hash: hash,
                    last_resume_command,
                    task_summary: live.meta.task_summary.clone(),
                    worktree_path: live.meta.worktree_path.clone(),
                });
            } else if let Some(record) = record_by_id.get(&id) {
                let agent_kind = record
                    .meta
                    .agent_kind
                    .clone()
                    .or_else(|| Some(registry.detect_from_command(&record.command)));
                let last_resume_command = record.last_resume_command.clone().or_else(|| {
                    record.meta.agent_session_hash.as_deref().map(|h| {
                        registry.build_resume_command_for(
                            agent_kind.as_ref(),
                            &record.command,
                            Some(h),
                        )
                    })
                });
                snapshots.push(TeamMemberSnapshot {
                    session_id: record.id.clone(),
                    name: record.name.clone(),
                    live: false,
                    command: record.command.clone(),
                    cwd: record.cwd.clone(),
                    created_at_ms: record.created_at_ms,
                    process: record.process.clone(),
                    status: record.status.clone(),
                    agent_kind,
                    role: if is_recorded_lead {
                        TeamRole::Lead
                    } else if record.meta.role == TeamRole::Solo {
                        TeamRole::Worker
                    } else {
                        record.meta.role
                    },
                    parent_session_id: record.meta.parent_session_id.clone(),
                    agent_session_hash: record.meta.agent_session_hash.clone(),
                    last_resume_command,
                    task_summary: record.meta.task_summary.clone(),
                    worktree_path: record.meta.worktree_path.clone(),
                });
            }
        }

        // Separate Lead from Workers.
        let mut lead: Option<TeamMemberSnapshot> = None;
        let mut workers: Vec<TeamMemberSnapshot> = Vec::new();
        for mut snap in snapshots {
            let is_lead = team.lead_session_id.as_ref() == Some(&snap.session_id)
                || (team.lead_session_id.is_none()
                    && lead.is_none()
                    && snap.role == TeamRole::Lead);
            if is_lead && lead.is_none() {
                snap.role = TeamRole::Lead;
                lead = Some(snap);
            } else {
                workers.push(snap);
            }
        }

        workers.sort_by(|a, b| {
            (a.created_at_ms, &a.session_id).cmp(&(b.created_at_ms, &b.session_id))
        });

        let running_count = lead.iter().filter(|m| m.is_running()).count()
            + workers.iter().filter(|m| m.is_running()).count();
        let total_count = usize::from(lead.is_some()) + workers.len();

        Self {
            team: team.clone(),
            lead,
            workers,
            running_count,
            total_count,
        }
    }

    /// Returns all members (lead first, then workers).
    pub fn all_members(&self) -> Vec<&TeamMemberSnapshot> {
        let mut out = Vec::with_capacity(self.total_count);
        if let Some(ref lead) = self.lead {
            out.push(lead);
        }
        out.extend(self.workers.iter());
        out
    }

    /// Returns flattened `(depth, member)` rows respecting nested `parent_session_id` links.
    ///
    /// Lead is depth `0`, direct children of the lead (or unparented workers) are depth `1`,
    /// and sub-workers spawned by another worker appear directly beneath their parent at `depth + 1`.
    pub fn tree_rows(&self) -> Vec<(usize, &TeamMemberSnapshot)> {
        let mut rows = Vec::with_capacity(self.total_count);
        let lead_id = self.lead.as_ref().map(|l| &l.session_id);
        if let Some(ref lead) = self.lead {
            rows.push((0, lead));
        }

        let worker_ids: HashSet<&SessionId> = self.workers.iter().map(|w| &w.session_id).collect();
        let mut children_by_parent: HashMap<&SessionId, Vec<&TeamMemberSnapshot>> = HashMap::new();
        let mut top_level_workers: Vec<&TeamMemberSnapshot> = Vec::new();

        for worker in &self.workers {
            match worker.parent_session_id.as_ref() {
                Some(parent_id)
                    if worker_ids.contains(parent_id) && parent_id != &worker.session_id =>
                {
                    children_by_parent
                        .entry(parent_id)
                        .or_default()
                        .push(worker);
                }
                _ => {
                    // Direct child of lead, or parent outside team / unset -> top-level worker.
                    let _ = lead_id;
                    top_level_workers.push(worker);
                }
            }
        }

        let mut visited: HashSet<&SessionId> = HashSet::new();
        fn visit<'a>(
            member: &'a TeamMemberSnapshot,
            depth: usize,
            children_by_parent: &HashMap<&'a SessionId, Vec<&'a TeamMemberSnapshot>>,
            visited: &mut HashSet<&'a SessionId>,
            rows: &mut Vec<(usize, &'a TeamMemberSnapshot)>,
        ) {
            if !visited.insert(&member.session_id) {
                return;
            }
            rows.push((depth, member));
            if let Some(children) = children_by_parent.get(&member.session_id) {
                for child in children {
                    visit(child, depth + 1, children_by_parent, visited, rows);
                }
            }
        }

        for worker in top_level_workers {
            visit(worker, 1, &children_by_parent, &mut visited, &mut rows);
        }
        // Append any cyclic workers defensively so no member is ever silently dropped.
        for worker in &self.workers {
            if !visited.contains(&worker.session_id) {
                visit(worker, 1, &children_by_parent, &mut visited, &mut rows);
            }
        }

        rows
    }

    /// Resolves a team member by exact name, exact session ID, or unique session ID prefix.
    pub fn resolve_member(&self, target: &str) -> Result<&TeamMemberSnapshot, CoreError> {
        let trimmed = target.trim();
        let members = self.all_members();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidTeamConfig {
                detail: "member target must not be empty".to_owned(),
            });
        }
        // 1. Exact name match
        if let Some(m) = members.iter().find(|m| m.name.as_deref() == Some(trimmed)) {
            return Ok(*m);
        }
        // 2. Exact session ID match
        if let Some(m) = members.iter().find(|m| m.session_id.as_str() == trimmed) {
            return Ok(*m);
        }
        // 3. Unique session ID prefix match
        let matches: Vec<&TeamMemberSnapshot> = members
            .into_iter()
            .filter(|m| m.session_id.as_str().starts_with(trimmed))
            .collect();
        match matches.len() {
            0 => Err(CoreError::InvalidTeamConfig {
                detail: format!(
                    "member {trimmed:?} not found in team {:?} ({})",
                    self.team.name, self.team.team_id
                ),
            }),
            1 => Ok(matches[0]),
            _ => {
                let ids: Vec<&str> = matches.iter().map(|m| m.session_id.as_str()).collect();
                Err(CoreError::InvalidTeamConfig {
                    detail: format!(
                        "ambiguous member prefix {trimmed:?} in team {:?}; matches: {}",
                        self.team.name,
                        ids.join(", ")
                    ),
                })
            }
        }
    }
}

/// Member specification inside a declarative [`TeamRecipe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRecipeMember {
    /// Coding agent kind to spawn (e.g., `agy`, `claude`, `codex`, `grok`, `gemini`).
    pub agent: AgentKind,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional explicit role override (defaults to `lead` for `recipe.lead`, `worker` for `recipe.workers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TeamRole>,
    /// Optional initial task summary attached to the spawned session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// If `true`, create an isolated git worktree before spawning this member.
    #[serde(default)]
    pub worktree: bool,
    /// Optional explicit command + args (overrides adapter `cli_binary`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Optional per-member working directory override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional F36 template name supplying command, args, labels and the first-message body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// Reusable team blueprint loaded from `~/.config/wells/teams/<recipe>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRecipe {
    /// Team name assigned when instantiating the recipe.
    pub name: String,
    /// Optional notes persisted onto the created [`TeamRecord`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional default working directory for the team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional Team Lead member spawned first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<TeamRecipeMember>,
    /// Worker members spawned under the Team Lead.
    #[serde(default)]
    pub workers: Vec<TeamRecipeMember>,
}

impl TeamRecipe {
    /// Validates recipe fields before launching any sessions.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.name.trim().is_empty() {
            return Err(CoreError::InvalidTeamConfig {
                detail: "team recipe `name` must not be empty".to_owned(),
            });
        }
        if self.lead.is_none() && self.workers.is_empty() {
            return Err(CoreError::InvalidTeamConfig {
                detail: "team recipe must declare a `lead` or at least one worker".to_owned(),
            });
        }
        for member in self.lead.iter().chain(self.workers.iter()) {
            if let Some(ref cmd) = member.command
                && (cmd.is_empty() || cmd[0].trim().is_empty())
            {
                return Err(CoreError::InvalidTeamConfig {
                    detail: format!(
                        "team recipe member {:?} has an empty `command` array",
                        member.name.as_deref().unwrap_or(member.agent.as_str())
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Resolves the directory storing team recipes (`WELLS_TEAMS_CONFIG_DIR` or `~/.config/wells/teams`).
pub fn default_teams_config_dir() -> Option<PathBuf> {
    if let Ok(raw) = env::var(ENV_WELLS_TEAMS_CONFIG_DIR) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("wells")
            .join("teams"),
    )
}

/// Loads a [`TeamRecipe`] by recipe name from the default config directory.
pub fn load_team_recipe(recipe_name: &str) -> Result<TeamRecipe, CoreError> {
    let dir = default_teams_config_dir().ok_or(CoreError::HomeDirUnavailable)?;
    load_team_recipe_from_dir(&dir, recipe_name)
}

/// Loads a [`TeamRecipe`] named `recipe_name` from `config_dir/<recipe_name>.json`.
pub fn load_team_recipe_from_dir(
    config_dir: &Path,
    recipe_name: &str,
) -> Result<TeamRecipe, CoreError> {
    let stem = recipe_name
        .trim()
        .strip_suffix(".json")
        .unwrap_or(recipe_name.trim());
    validate_team_id(stem)?;
    let path = config_dir.join(format!("{stem}.json"));
    load_team_recipe_from_path(&path)
}

/// Loads and validates a [`TeamRecipe`] directly from `path`.
pub fn load_team_recipe_from_path(path: &Path) -> Result<TeamRecipe, CoreError> {
    let recipe = read_json::<TeamRecipe>(path)?.ok_or_else(|| CoreError::InvalidTeamConfig {
        detail: format!("team recipe not found: {}", path.display()),
    })?;
    recipe.validate()?;
    Ok(recipe)
}

/// Filter options for [`query_history`] and [`filter_history`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryFilter {
    /// Only include sessions matching this coding-agent kind.
    pub agent_kind: Option<AgentKind>,
    /// Only include sessions matching this team ID or team name.
    pub team: Option<String>,
    /// Only include sessions whose `cwd` contains this substring (case-insensitive).
    pub cwd_contains: Option<String>,
    /// Maximum number of newest records to return.
    pub limit: Option<usize>,
}

/// Queries persisted session records from `<state_dir>/sessions/` without requiring a live daemon.
///
/// Returns matching records sorted newest-first (`created_at_ms` descending).
pub fn query_history(
    state_dir: &Path,
    filter: &HistoryFilter,
) -> Result<Vec<SessionRecord>, CoreError> {
    let scan = scan_records(state_dir)?;
    // If `filter.team` matches a persisted team name or ID prefix, resolve its canonical team_id too.
    let resolved_team_id = filter.team.as_deref().and_then(|raw| {
        let store = TeamStore {
            state_dir: state_dir.to_path_buf(),
        };
        store.find_team(raw).ok().map(|t| t.team_id)
    });
    Ok(filter_history_with_team_id(
        scan.records,
        filter,
        resolved_team_id.as_deref(),
    ))
}

/// Pure history filtering and newest-first sorting helper over an in-memory slice of records.
pub fn filter_history(records: Vec<SessionRecord>, filter: &HistoryFilter) -> Vec<SessionRecord> {
    filter_history_with_team_id(records, filter, None)
}

fn filter_history_with_team_id(
    mut records: Vec<SessionRecord>,
    filter: &HistoryFilter,
    resolved_team_id: Option<&str>,
) -> Vec<SessionRecord> {
    let team_needle = filter
        .team
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd_needle = filter
        .cwd_contains
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    records.retain(|record| {
        if let Some(ref wanted_agent) = filter.agent_kind
            && record.meta.agent_kind.as_ref() != Some(wanted_agent)
        {
            return false;
        }
        if let Some(wanted_team) = team_needle {
            let direct_id = record
                .meta
                .team_id
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(wanted_team));
            let direct_name = record
                .meta
                .team_name
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(wanted_team));
            let resolved_match = resolved_team_id
                .is_some_and(|tid| record.meta.team_id.as_deref().is_some_and(|t| t == tid));
            if !direct_id && !direct_name && !resolved_match {
                return false;
            }
        }
        if let Some(ref needle) = cwd_needle
            && !record.cwd.to_ascii_lowercase().contains(needle)
        {
            return false;
        }
        true
    });

    // Sort newest-first; tie-break deterministically by session ID descending.
    records.sort_by(|a, b| (b.created_at_ms, &b.id).cmp(&(a.created_at_ms, &a.id)));

    if let Some(limit) = filter.limit {
        records.truncate(limit);
    }
    records
}

/// Optional team metadata overrides applied when reviving a session inside a team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviveTeamOverride {
    /// Target team ID.
    pub team_id: String,
    /// Target team human-readable name.
    pub team_name: String,
    /// Optional explicit team role (`Lead` / `Worker`).
    pub role: Option<TeamRole>,
    /// Optional remapped parent session ID (e.g., pointing to a newly revived Team Lead).
    pub parent_session_id: Option<SessionId>,
}

/// Complete revive spawn specification built from a persisted [`SessionRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviveSpec {
    /// Original session ID being revived.
    pub resumed_from: SessionId,
    /// Ready-to-send `session.spawn` parameters.
    pub spawn_params: SessionSpawnParams,
    /// `true` when `AgentRegistry::build_resume_command` synthesized a native hash resume command.
    pub used_native_hash: bool,
}

/// Synthesizes [`ReviveSpec`] / [`SessionSpawnParams`] to revive `record` using
/// [`AgentRegistry::build_resume_command`], preserving vendor identity, native session hash,
/// team linkage, task summary, and git worktree metadata.
pub fn build_revive_spawn_params(
    record: &SessionRecord,
    registry: &AgentRegistry,
    new_name: Option<String>,
    cwd_override: Option<String>,
    team_override: Option<ReviveTeamOverride>,
) -> ReviveSpec {
    let command = registry.build_resume_command(record);
    let resolved_kind = record
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&record.command));

    let has_hash = record
        .meta
        .agent_session_hash
        .as_deref()
        .map(str::trim)
        .is_some_and(|h| !h.is_empty());
    let adapter_supports_resume = registry
        .get(&resolved_kind)
        .is_some_and(|a| !a.resume_args.is_empty());
    let used_native_hash = has_hash && adapter_supports_resume;

    let (team_id, team_name, role, parent_session_id) = match team_override {
        Some(ov) => (
            Some(ov.team_id),
            Some(ov.team_name),
            ov.role.or(Some(record.meta.role)),
            ov.parent_session_id
                .or_else(|| record.meta.parent_session_id.clone()),
        ),
        None => (
            record.meta.team_id.clone(),
            record.meta.team_name.clone(),
            if record.meta.role.is_solo() {
                None
            } else {
                Some(record.meta.role)
            },
            record.meta.parent_session_id.clone(),
        ),
    };

    let name = new_name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| record.name.clone());
    let cwd = cwd_override
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| record.cwd.clone());

    let spawn_params = SessionSpawnParams {
        name,
        command,
        cwd: Some(cwd),
        env: BTreeMap::new(),
        cols: None,
        rows: None,
        agent_kind: Some(resolved_kind),
        team_id,
        team_name,
        role,
        parent_session_id,
        agent_session_hash: record.meta.agent_session_hash.clone(),
        task_summary: record.meta.task_summary.clone(),
        worktree_path: record.meta.worktree_path.clone(),
        labels: record.labels.clone(),
    };

    ReviveSpec {
        resumed_from: record.id.clone(),
        spawn_params,
        used_native_hash,
    }
}

/// Formats a direct or broadcast message injected into a team member's PTY stdin.
pub fn format_team_message(
    from_label: &str,
    team_name: &str,
    broadcast: bool,
    message: &str,
) -> String {
    if broadcast {
        format!("[WELLS TEAM:{team_name} BROADCAST from {from_label}] {message}")
    } else {
        format!("[WELLS TEAM:{team_name} from {from_label}] {message}")
    }
}

/// Pure formatter synthesizing a structured handoff prompt from a source session's recent
/// VT100 screen excerpt, optional operator note, and best-effort `git status --short`.
pub fn build_handoff_payload(
    from_label: &str,
    to_label: &str,
    note: Option<&str>,
    screen_excerpt: &str,
    git_status_short: Option<&str>,
) -> String {
    let mut sections = vec![format!("[WELLS HANDOFF from {from_label} -> {to_label}]")];

    if let Some(note_text) = note.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("Note: {note_text}"));
    }

    if let Some(git_text) = git_status_short {
        let trimmed = git_text.trim_end();
        if trimmed.is_empty() {
            sections.push("Git status: (clean)".to_owned());
        } else {
            sections.push(format!("Git status:\n{trimmed}"));
        }
    }

    let trimmed_excerpt = screen_excerpt.trim_matches(['\r', '\n']);
    if trimmed_excerpt.is_empty() {
        sections.push(format!("Recent output from {from_label}: (no output)"));
    } else {
        sections.push(format!(
            "Recent output from {from_label}:\n{trimmed_excerpt}"
        ));
    }

    sections.push("[END WELLS HANDOFF]".to_owned());
    sections.join("\n")
}

/// Metadata returned when [`create_git_worktree`] succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitWorktreeOutcome {
    /// Canonical git repository root.
    pub repo_root: PathBuf,
    /// Newly created worktree directory (`<repo_root>/.worktrees/wells-<team>-<member>`).
    pub worktree_path: PathBuf,
    /// Newly created git branch (`wells/<team>/<member>`).
    pub branch_name: String,
}

/// Creates an isolated git worktree at `<repo_root>/.worktrees/wells-<team_slug>-<member_name>`
/// checked out on a new branch `wells/<team_slug>/<member_name>`.
///
/// Fails cleanly with [`CoreError::GitWorktreeFailed`] if `repo_cwd` is not inside a git
/// repository, has no commits yet, or if the target path or branch already exists.
pub fn create_git_worktree(
    repo_cwd: &Path,
    team_slug: &str,
    member_name: &str,
) -> Result<GitWorktreeOutcome, CoreError> {
    if !repo_cwd.is_dir() {
        return Err(CoreError::GitWorktreeFailed {
            detail: format!("directory does not exist: {}", repo_cwd.display()),
        });
    }

    // 1. Verify git repository and locate root.
    let toplevel = run_git(repo_cwd, &["rev-parse", "--show-toplevel"])?;
    if !toplevel.status.success() {
        let stderr = String::from_utf8_lossy(&toplevel.stderr).trim().to_owned();
        return Err(CoreError::GitWorktreeFailed {
            detail: format!(
                "{} is not inside a git repository ({})",
                repo_cwd.display(),
                if stderr.is_empty() {
                    "git rev-parse failed"
                } else {
                    &stderr
                }
            ),
        });
    }
    let repo_root = PathBuf::from(String::from_utf8_lossy(&toplevel.stdout).trim());

    // 2. Ensure repository has an initial commit so `git worktree add -b` can branch from HEAD.
    let head = run_git(&repo_root, &["rev-parse", "--verify", "HEAD"])?;
    if !head.status.success() {
        return Err(CoreError::GitWorktreeFailed {
            detail: format!(
                "git repository at {} has no commits yet; create an initial commit before using --worktree",
                repo_root.display()
            ),
        });
    }

    let t_slug = slugify_team_component(team_slug, "team");
    let m_slug = slugify_team_component(member_name, "worker");
    let worktree_dir_name = format!("wells-{t_slug}-{m_slug}");
    let worktrees_parent = repo_root.join(".worktrees");
    let worktree_path = worktrees_parent.join(&worktree_dir_name);
    let branch_name = format!("wells/{t_slug}/{m_slug}");

    if worktree_path.exists() {
        return Err(CoreError::GitWorktreeFailed {
            detail: format!("worktree path already exists: {}", worktree_path.display()),
        });
    }

    let ref_check = run_git(
        &repo_root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ],
    )?;
    if ref_check.status.success() {
        return Err(CoreError::GitWorktreeFailed {
            detail: format!("git branch {branch_name:?} already exists"),
        });
    }

    fs::create_dir_all(&worktrees_parent)?;

    let worktree_path_str = worktree_path.to_string_lossy().into_owned();
    let add = run_git(
        &repo_root,
        &["worktree", "add", "-b", &branch_name, &worktree_path_str],
    )?;
    if !add.status.success() {
        let stderr = String::from_utf8_lossy(&add.stderr).trim().to_owned();
        return Err(CoreError::GitWorktreeFailed {
            detail: format!("`git worktree add` failed: {stderr}"),
        });
    }

    Ok(GitWorktreeOutcome {
        repo_root,
        worktree_path,
        branch_name,
    })
}

/// Best-effort `git status --short` inside `cwd`. Returns `None` when `cwd` is not a git repo
/// or `git` is unavailable.
pub fn git_status_short(cwd: &Path) -> Option<String> {
    if !cwd.is_dir() {
        return None;
    }
    let output = git_command(cwd).args(["status", "--short"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned(),
    )
}

fn git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    // Strip inherited git-hook/repo override env vars so `-C <cwd>` always inspects `cwd`
    // rather than an unrelated parent repository (e.g., when invoked inside a git hook).
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(var);
    }
    cmd.arg("-C").arg(cwd);
    cmd
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<std::process::Output, CoreError> {
    git_command(cwd)
        .args(args)
        .output()
        .map_err(|err| CoreError::GitWorktreeFailed {
            detail: format!("failed to invoke `git`: {err}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statefile::test_support::TempDir;
    use wells_protocol::{AgentState, DEFAULT_COLS, DEFAULT_ROWS, SessionMeta};

    #[allow(clippy::too_many_arguments)]
    fn make_session_info(
        id: &str,
        name: Option<&str>,
        kind: AgentKind,
        team_id: Option<&str>,
        team_name: Option<&str>,
        role: TeamRole,
        parent: Option<&str>,
        hash: Option<&str>,
        created_at_ms: u64,
        running: bool,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: name.map(ToOwned::to_owned),
            labels: BTreeMap::new(),
            command: vec![kind.as_str().to_owned()],
            cwd: "/tmp/repo".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process: if running {
                ProcessState::Running { pid: 1000 }
            } else {
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: created_at_ms + 100,
                }
            },
            status: AgentStatus {
                state: if running {
                    AgentState::Working
                } else {
                    AgentState::Done
                },
                app: Some(kind.as_str().to_owned()),
                message: None,
                updated_at_ms: created_at_ms + 50,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(kind),
                team_id: team_id.map(ToOwned::to_owned),
                team_name: team_name.map(ToOwned::to_owned),
                role,
                parent_session_id: parent.map(SessionId::new),
                agent_session_hash: hash.map(ToOwned::to_owned),
                task_summary: Some("Work on feature".to_owned()),
                worktree_path: None,
                foreground_agent: None,
            },
        }
    }

    fn make_record(info: &SessionInfo) -> SessionRecord {
        SessionRecord::from_spawn(info, info.created_at_ms)
    }

    #[test]
    fn validate_team_id_rejects_path_traversal_and_special_chars() {
        for ok in ["team-1", "core_platform", "A123", "my-team-01ffaa"] {
            assert!(validate_team_id(ok).is_ok(), "should accept {ok:?}");
        }
        for bad in [
            "",
            "..",
            "../evil",
            "a/b",
            "a\\b",
            "team.json",
            "has space",
            "bad$id",
            &"a".repeat(MAX_TEAM_ID_LEN + 1),
        ] {
            let err = validate_team_id(bad).expect_err(&format!("must reject {bad:?}"));
            assert!(matches!(err, CoreError::UnsafeTeamId { .. }), "got {err:?}");
        }
    }

    #[test]
    fn archive_team_hides_it_from_active_lists_and_is_idempotent() {
        let tmp = TempDir::new("team-archive");
        let store = TeamStore::open_at(tmp.path()).expect("open TeamStore");
        let team = store
            .create_team("Gone", "/tmp/project", None, None)
            .expect("create team");
        let archived = store.archive_team(&team.team_id).expect("archive");
        let stamp = archived.archived_at_ms.expect("archived timestamp");
        assert!(store.list_teams(false).unwrap().is_empty());
        assert_eq!(store.list_teams(true).unwrap().len(), 1);
        let again = store.archive_team(&team.team_id).expect("archive again");
        assert_eq!(again.archived_at_ms, Some(stamp));
        assert!(store.archive_team("missing-000000").is_err());
        let revived = store
            .replace_member(
                &team.team_id,
                &SessionId::new("old00001"),
                SessionId::new("new00001"),
                true,
            )
            .expect("revive member");
        assert!(!revived.is_archived());
        store
            .archive_team(&team.team_id)
            .expect("archive once more");
        let joined = store
            .add_member(&team.team_id, SessionId::new("join0001"), false)
            .expect("join");
        assert!(!joined.is_archived());
    }

    #[test]
    fn team_store_atomic_crud_lookup_and_mailbox_round_trip() {
        let tmp = TempDir::new("team-store");
        let store = TeamStore::open_at(tmp.path()).expect("open TeamStore");

        let t1 = store
            .create_team(
                "Core",
                "/tmp/project",
                Some(SessionId::new("lead0001")),
                Some("Sprint 1".into()),
            )
            .expect("create t1");
        assert_eq!(t1.schema_version, TEAM_RECORD_SCHEMA_VERSION);
        assert_eq!(t1.name, "Core");
        assert_eq!(t1.lead_session_id, Some(SessionId::new("lead0001")));
        assert_eq!(t1.member_session_ids, vec![SessionId::new("lead0001")]);

        // Add worker & deduplicate.
        let t1 = store
            .add_member(&t1.team_id, SessionId::new("work0001"), false)
            .expect("add worker");
        let t1 = store
            .add_member(&t1.team_id, SessionId::new("work0001"), false)
            .expect("dedup worker");
        assert_eq!(t1.member_session_ids.len(), 2);

        // Promote worker to lead.
        let (t1, prev_lead) = store
            .promote_lead(&t1.team_id, SessionId::new("work0001"))
            .expect("promote");
        assert_eq!(prev_lead, Some(SessionId::new("lead0001")));
        assert_eq!(t1.lead_session_id, Some(SessionId::new("work0001")));

        // Reuse name: newer team wins on `find_team("Core")`.
        let mut t2 = store
            .create_team("Core", "/tmp/project-2", None, None)
            .expect("create t2");
        t2.created_at_ms = t1.created_at_ms + 50;
        store.save(&t2).expect("save t2 with newer timestamp");

        assert_eq!(
            store.find_team(&t1.team_id).expect("exact id").team_id,
            t1.team_id
        );
        assert_eq!(
            store.find_team("Core").expect("name newest").team_id,
            t2.team_id
        );

        // Mailbox append & read round-trip.
        let msg1 = TeamMessage {
            timestamp_ms: 1000,
            from: "lead".to_owned(),
            to: Some("work0001".to_owned()),
            kind: TeamMessageKind::Msg,
            body: "Please run tests".to_owned(),
        };
        let msg2 = TeamMessage {
            timestamp_ms: 1001,
            from: "lead".to_owned(),
            to: None,
            kind: TeamMessageKind::Broadcast,
            body: "Freeze commits".to_owned(),
        };
        store
            .record_message(&t1.team_id, &msg1)
            .expect("record msg1");
        store
            .record_message(&t1.team_id, &msg2)
            .expect("record msg2");
        let loaded_msgs = store.read_messages(&t1.team_id).expect("read messages");
        assert_eq!(loaded_msgs, vec![msg1, msg2]);

        // Mailbox `.messages.jsonl` must not confuse `list_teams`.
        let listed = store.list_teams(false).expect("list teams");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].team_id, t2.team_id);
    }

    #[test]
    fn team_hierarchy_merges_live_exited_and_nested_workers() {
        let registry = AgentRegistry::builtin();
        let team = TeamRecord {
            schema_version: 1,
            team_id: "alpha-123456".to_owned(),
            name: "alpha".to_owned(),
            lead_session_id: Some(SessionId::new("lead0001")),
            member_session_ids: vec![
                SessionId::new("lead0001"),
                SessionId::new("w1000001"),
                SessionId::new("w2000002"),
                SessionId::new("w3000003"),
            ],
            cwd: "/tmp/repo".to_owned(),
            created_at_ms: 100,
            archived_at_ms: None,
            notes: None,
        };

        let lead_live = make_session_info(
            "lead0001",
            Some("lead-agy"),
            AgentKind::Agy,
            Some("alpha-123456"),
            Some("alpha"),
            TeamRole::Lead,
            None,
            Some("agy_hash_1"),
            100,
            true,
        );
        let w1_live = make_session_info(
            "w1000001",
            Some("claude-dev"),
            AgentKind::Claude,
            Some("alpha-123456"),
            Some("alpha"),
            TeamRole::Worker,
            Some("lead0001"),
            Some("cl_hash_2"),
            200,
            true,
        );
        // w2 exited and is only in persisted records (offline).
        let w2_exited_info = make_session_info(
            "w2000002",
            Some("codex-test"),
            AgentKind::Codex,
            Some("alpha-123456"),
            Some("alpha"),
            TeamRole::Worker,
            Some("lead0001"),
            Some("cx_hash_3"),
            300,
            false,
        );
        // w3 is a nested sub-worker spawned by w1.
        let w3_live = make_session_info(
            "w3000003",
            Some("grok-sub"),
            AgentKind::Grok,
            Some("alpha-123456"),
            Some("alpha"),
            TeamRole::Worker,
            Some("w1000001"),
            None,
            400,
            true,
        );

        let live = vec![lead_live.clone(), w1_live.clone(), w3_live.clone()];
        let persisted = vec![
            make_record(&lead_live),
            make_record(&w1_live),
            make_record(&w2_exited_info),
            make_record(&w3_live),
        ];

        let hierarchy = TeamHierarchy::build(&team, &live, &persisted, &registry);
        assert_eq!(hierarchy.total_count, 4);
        assert_eq!(hierarchy.running_count, 3);
        assert_eq!(
            hierarchy.lead.as_ref().map(|l| l.session_id.as_str()),
            Some("lead0001")
        );

        // Tree rows: lead(0), w1(1), w3(2 under w1), w2(1 offline).
        let rows: Vec<(usize, &str, bool)> = hierarchy
            .tree_rows()
            .into_iter()
            .map(|(d, m)| (d, m.session_id.as_str(), m.live))
            .collect();
        assert_eq!(
            rows,
            vec![
                (0, "lead0001", true),
                (1, "w1000001", true),
                (2, "w3000003", true),
                (1, "w2000002", false),
            ]
        );

        // Exited member preserves its native resume command.
        let w2 = hierarchy.resolve_member("codex-test").expect("resolve w2");
        assert!(!w2.live);
        assert_eq!(
            w2.last_resume_command,
            Some(vec![
                "codex".to_owned(),
                "resume".to_owned(),
                "cx_hash_3".to_owned()
            ])
        );
        assert_eq!(
            hierarchy
                .resolve_member("w100")
                .expect("unique prefix")
                .session_id
                .as_str(),
            "w1000001"
        );
    }

    #[test]
    fn team_recipe_serde_load_and_validation() {
        let tmp = TempDir::new("team-recipe");
        let recipe = TeamRecipe {
            name: "fullstack".to_owned(),
            notes: Some("Cross-agent squad".to_owned()),
            cwd: Some("/tmp/repo".to_owned()),
            lead: Some(TeamRecipeMember {
                agent: AgentKind::Agy,
                name: Some("lead".to_owned()),
                role: Some(TeamRole::Lead),
                task: Some("Coordinate".to_owned()),
                worktree: false,
                command: None,
                cwd: None,
                template: Some("lead".to_owned()),
            }),
            workers: vec![TeamRecipeMember {
                agent: AgentKind::Claude,
                name: Some("backend".to_owned()),
                role: Some(TeamRole::Worker),
                task: Some("Build API".to_owned()),
                worktree: true,
                command: Some(vec![
                    "/bin/sh".to_owned(),
                    "-c".to_owned(),
                    "sleep 1".to_owned(),
                ]),
                cwd: None,
                template: None,
            }],
        };

        let recipe_path = tmp.path().join("fullstack.json");
        write_json_atomic(&recipe_path, &recipe).expect("write recipe");

        let loaded =
            load_team_recipe_from_dir(tmp.path(), "fullstack").expect("load recipe by name");
        assert_eq!(loaded, recipe);

        // Reject path traversal recipe names.
        let err =
            load_team_recipe_from_dir(tmp.path(), "../escape").expect_err("must reject traversal");
        assert!(matches!(err, CoreError::UnsafeTeamId { .. }));

        // Reject empty recipe with neither lead nor workers.
        let bad = TeamRecipe {
            name: "empty".to_owned(),
            notes: None,
            cwd: None,
            lead: None,
            workers: vec![],
        };
        assert!(matches!(
            bad.validate(),
            Err(CoreError::InvalidTeamConfig { .. })
        ));
    }

    #[test]
    fn history_filtering_and_newest_first_sorting() {
        let mut s1 = make_session_info(
            "00000001",
            Some("a"),
            AgentKind::Claude,
            Some("t-alpha"),
            Some("alpha"),
            TeamRole::Worker,
            None,
            None,
            100,
            false,
        );
        s1.cwd = "/Users/dev/project-api".to_owned();

        let mut s2 = make_session_info(
            "00000002",
            Some("b"),
            AgentKind::Codex,
            Some("t-alpha"),
            Some("alpha"),
            TeamRole::Worker,
            None,
            None,
            300,
            false,
        );
        s2.cwd = "/Users/dev/project-web".to_owned();

        let mut s3 = make_session_info(
            "00000003",
            Some("c"),
            AgentKind::Claude,
            Some("t-beta"),
            Some("beta"),
            TeamRole::Lead,
            None,
            None,
            200,
            false,
        );
        s3.cwd = "/Users/dev/project-api/v2".to_owned();

        let all = vec![make_record(&s1), make_record(&s2), make_record(&s3)];

        // Unfiltered: newest-first (s2, s3, s1).
        let sorted = filter_history(all.clone(), &HistoryFilter::default());
        let ids: Vec<&str> = sorted.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["00000002", "00000003", "00000001"]);

        // Filter by agent + cwd + limit.
        let filtered = filter_history(
            all.clone(),
            &HistoryFilter {
                agent_kind: Some(AgentKind::Claude),
                team: None,
                cwd_contains: Some("PROJECT-API".to_owned()),
                limit: Some(1),
            },
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id.as_str(), "00000003");

        // Filter by team name.
        let team_filtered = filter_history(
            all,
            &HistoryFilter {
                team: Some("alpha".to_owned()),
                ..Default::default()
            },
        );
        let team_ids: Vec<&str> = team_filtered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(team_ids, vec!["00000002", "00000001"]);
    }

    #[test]
    fn build_revive_spawn_params_uses_native_hash_and_applies_overrides() {
        let registry = AgentRegistry::builtin();
        let with_hash = make_session_info(
            "aaaa1111",
            Some("codex-worker"),
            AgentKind::Codex,
            Some("t-1"),
            Some("squad"),
            TeamRole::Worker,
            Some("lead0001"),
            Some("cx_sess_9988"),
            500,
            false,
        );
        let rec = make_record(&with_hash);

        let spec = build_revive_spawn_params(
            &rec,
            &registry,
            Some("codex-worker-2".to_owned()),
            Some("/tmp/override".to_owned()),
            Some(ReviveTeamOverride {
                team_id: "t-1".to_owned(),
                team_name: "squad".to_owned(),
                role: Some(TeamRole::Worker),
                parent_session_id: Some(SessionId::new("lead0002")),
            }),
        );
        assert_eq!(spec.resumed_from, SessionId::new("aaaa1111"));
        assert!(spec.used_native_hash);
        assert_eq!(
            spec.spawn_params.command,
            vec!["codex", "resume", "cx_sess_9988"]
        );
        assert_eq!(spec.spawn_params.name.as_deref(), Some("codex-worker-2"));
        assert_eq!(spec.spawn_params.cwd.as_deref(), Some("/tmp/override"));
        assert_eq!(
            spec.spawn_params.parent_session_id,
            Some(SessionId::new("lead0002"))
        );
        assert_eq!(
            spec.spawn_params.agent_session_hash.as_deref(),
            Some("cx_sess_9988")
        );

        // Without hash, falls back to original command and marks `used_native_hash = false`.
        let without_hash = make_session_info(
            "bbbb2222",
            Some("plain-claude"),
            AgentKind::Claude,
            None,
            None,
            TeamRole::Solo,
            None,
            None,
            600,
            false,
        );
        let spec_no_hash =
            build_revive_spawn_params(&make_record(&without_hash), &registry, None, None, None);
        assert!(!spec_no_hash.used_native_hash);
        assert_eq!(spec_no_hash.spawn_params.command, vec!["claude"]);
        assert_eq!(
            spec_no_hash.spawn_params.name.as_deref(),
            Some("plain-claude")
        );
    }

    #[test]
    fn build_handoff_payload_formats_note_git_and_excerpt() {
        let full = build_handoff_payload(
            "claude-dev",
            "codex-review",
            Some("Check edge cases"),
            "\nline 1\nline 2\n",
            Some(" M src/lib.rs\n"),
        );
        assert!(full.starts_with("[WELLS HANDOFF from claude-dev -> codex-review]\n"));
        assert!(full.contains("Note: Check edge cases\n"));
        assert!(full.contains("Git status:\n M src/lib.rs\n"));
        assert!(full.contains("Recent output from claude-dev:\nline 1\nline 2\n"));
        assert!(full.ends_with("[END WELLS HANDOFF]"));

        let minimal = build_handoff_payload("a", "b", None, "", None);
        assert!(!minimal.contains("Note:"));
        assert!(!minimal.contains("Git status:"));
        assert!(minimal.contains("Recent output from a: (no output)"));
    }

    #[test]
    fn create_git_worktree_rejects_non_git_directory() {
        let tmp = TempDir::new("non-git");
        let err =
            create_git_worktree(tmp.path(), "core", "worker-1").expect_err("non-git dir must fail");
        assert!(
            matches!(err, CoreError::GitWorktreeFailed { .. }),
            "got {err:?}"
        );
    }
}

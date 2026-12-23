//! Pure state model, Team Tree grouping, Attention Queue, Inspector Panel state,
//! History/Revive filter state, and keyboard state machine for `wells-tui`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use wells_core::{AgentRegistry, AuditEntry, AuditKind, SessionRecord, TeamRecord};
use wells_protocol::{
    AgentKind, AgentState, DaemonEvent, ProcessState, SessionId, SessionInfo, TeamRole,
};

/// Aggregated Attention Inbox counters across all tracked sessions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AttentionCounts {
    /// Running sessions needing human attention (`Blocked` or `attention.is_some()`).
    pub blocked: usize,
    /// Running sessions in [`AgentState::Error`].
    pub error: usize,
    /// Running sessions in [`AgentState::Working`].
    pub working: usize,
    /// Running sessions in [`AgentState::Done`].
    pub done: usize,
    /// Running sessions in [`AgentState::Idle`].
    pub idle: usize,
    /// Sessions whose underlying process has exited.
    pub exited: usize,
    /// Total sessions tracked.
    pub total: usize,
}

/// Resolved visual identity for a session's coding agent from [`AgentRegistry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBadge {
    /// Resolved agent vendor/runtime kind.
    pub kind: AgentKind,
    /// Human-readable display name (e.g., `"Claude Code"`).
    pub display_name: String,
    /// Single-cell icon glyph (e.g., `"✦"`).
    pub icon_glyph: String,
    /// Brand accent color as `#RRGGBB`.
    pub accent_hex: String,
}

/// Cached background git repository summary for a session working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSummary {
    /// Active branch name (or `"HEAD"` when detached), if inside a git repository.
    pub branch: Option<String>,
    /// Number of modified/untracked paths reported by `git status --short`.
    pub dirty_count: usize,
    /// `true` when the directory is inside a git repository.
    pub is_repo: bool,
}

impl GitSummary {
    /// Formats this git summary for display in the Inspector Panel.
    pub fn display_label(&self) -> String {
        if !self.is_repo {
            return "not a git repo".to_owned();
        }
        let branch = self.branch.as_deref().unwrap_or("HEAD");
        if self.dirty_count == 0 {
            format!("{branch} (clean)")
        } else {
            format!("{branch} ({} dirty)", self.dirty_count)
        }
    }
}

/// Condensed audit timeline row shown in the Agent Inspector Panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    /// UNIX epoch timestamp in milliseconds when the event occurred.
    pub timestamp_ms: u64,
    /// Short event summary (e.g., `"working -> blocked"`).
    pub label: String,
    /// Optional status message or exit detail.
    pub detail: Option<String>,
}

/// Extracts up to `max_entries` recent status/lifecycle timeline items from a [`SessionRecord`].
pub fn timeline_from_record(record: &SessionRecord, max_entries: usize) -> Vec<TimelineEntry> {
    if max_entries == 0 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for event in &record.events {
        if let Some(item) = timeline_entry_from_audit(event) {
            entries.push(item);
        }
    }
    if entries.len() > max_entries {
        entries.drain(0..entries.len() - max_entries);
    }
    entries
}

fn timeline_entry_from_audit(entry: &AuditEntry) -> Option<TimelineEntry> {
    match &entry.kind {
        AuditKind::Spawned { pid } => Some(TimelineEntry {
            timestamp_ms: entry.timestamp_ms,
            label: "spawned".to_owned(),
            detail: pid.map(|p| format!("pid {p}")),
        }),
        AuditKind::StatusChanged {
            from,
            to,
            app,
            message,
        } => {
            let label = match app.as_deref().filter(|a| !a.is_empty()) {
                Some(app_name) => format!("{from} -> {to} ({app_name})"),
                None => format!("{from} -> {to}"),
            };
            Some(TimelineEntry {
                timestamp_ms: entry.timestamp_ms,
                label,
                detail: message
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(ToOwned::to_owned),
            })
        }
        AuditKind::Exited { exit_code, signal } => {
            let detail = match (exit_code, signal.as_deref()) {
                (Some(code), _) => Some(format!("code {code}")),
                (None, Some(sig)) => Some(sig.to_owned()),
                (None, None) => None,
            };
            Some(TimelineEntry {
                timestamp_ms: entry.timestamp_ms,
                label: "exited".to_owned(),
                detail,
            })
        }
        AuditKind::Lost { reason } => Some(TimelineEntry {
            timestamp_ms: entry.timestamp_ms,
            label: "lost".to_owned(),
            detail: Some(reason.clone()),
        }),
        AuditKind::MetaUpdated { .. } | AuditKind::Removed => None,
    }
}

/// Row rendered in the Team Tree sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    /// Non-selectable header row for a cross-agent team.
    TeamHeader {
        /// Canonical team identifier (or name fallback when `team_id` is absent).
        team_id: String,
        /// Human-readable team name.
        team_name: String,
        /// Count of running team members needing human attention.
        needs_you_count: usize,
        /// Count of running team members.
        running_count: usize,
        /// Total sessions in this team group.
        total_count: usize,
    },
    /// Non-selectable header row for standalone sessions not belonging to any team.
    SoloHeader {
        /// Count of running solo sessions needing human attention.
        needs_you_count: usize,
        /// Count of running solo sessions.
        running_count: usize,
        /// Total solo sessions.
        total_count: usize,
    },
    /// Selectable session row inside a team or solo group.
    Session {
        /// Referenced session ID.
        session_id: SessionId,
        /// Visual tree depth (`0` for solo or team lead, `1` for direct workers, `2+` for nested).
        depth: usize,
        /// `true` when this node is the Team Lead of its team.
        is_lead: bool,
        /// Box-drawing tree prefix (e.g., `""`, `"├─ "`, `"└─ "`, `"│  └─ "`).
        tree_prefix: String,
    },
}

impl TreeRow {
    /// Returns the session ID if this row represents a selectable session.
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::Session { session_id, .. } => Some(session_id),
            Self::TeamHeader { .. } | Self::SoloHeader { .. } => None,
        }
    }

    /// Returns `true` if this row is a non-selectable group header.
    pub fn is_header(&self) -> bool {
        !matches!(self, Self::Session { .. })
    }
}

/// Active tab inside the History & Revive modal overlay.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HistoryTab {
    /// Browse persisted individual sessions from `SessionStore`.
    #[default]
    Sessions,
    /// Browse persisted cross-agent teams from `TeamStore`.
    Teams,
}

impl HistoryTab {
    /// Toggles between [`Self::Sessions`] and [`Self::Teams`].
    pub fn toggle(self) -> Self {
        match self {
            Self::Sessions => Self::Teams,
            Self::Teams => Self::Sessions,
        }
    }
}

/// Interactive state of the History & Revive modal overlay (`H`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HistoryOverlayState {
    /// Active tab (`Sessions` or `Teams`).
    pub tab: HistoryTab,
    /// Live case-insensitive text search filter.
    pub query: String,
    /// Selected index within the currently filtered list.
    pub selected: usize,
    /// When `true`, printable keys edit `query` live; when `false`, `j`/`k` navigate and `/`
    /// focuses the filter input.
    pub filter_focused: bool,
}

/// Active keyboard input mode of the dashboard.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum InputMode {
    /// Standard list navigation and single-key command mode.
    #[default]
    Normal,
    /// Inline/modal input for sending a quick reply (`session.quick_reply`) to a running session.
    QuickReply {
        /// Target session ID receiving the reply.
        target: SessionId,
        /// Current text typed by the user.
        buffer: String,
        /// Optional suggested quick-reply choices from `AttentionInfo::choices`.
        choices: Vec<String>,
    },
    /// Modal form for spawning a new managed session.
    NewSession {
        /// Optional human-readable session name.
        name: String,
        /// Optional command line (blank defaults to `$SHELL`).
        command: String,
        /// `false` focuses `name`, `true` focuses `command`.
        focus_command: bool,
    },
    /// History & Revive modal overlay (`H`) for reviving persisted sessions or teams.
    History(HistoryOverlayState),
    /// Modal keyboard-shortcut help overlay.
    Help,
}

/// Side-effecting action returned by [`DashboardState::handle_key_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Pure UI state change (or ignored key); no daemon RPC required.
    None,
    /// Exit the dashboard cleanly.
    Quit,
    /// Re-fetch session list, selected terminal preview, and inspector data from the daemon.
    Refresh,
    /// Suspend the dashboard and attach interactively to the given session.
    Attach(SessionId),
    /// Send raw input via `session.send` (followed by carriage return) to the target session.
    SendReply {
        /// Target session ID.
        target: SessionId,
        /// Reply text to write.
        text: String,
    },
    /// Dispatch a structured `session.quick_reply` to the target session, clearing `Needs You`.
    QuickReply {
        /// Target session ID.
        target: SessionId,
        /// Reply text or chosen option to write.
        text: String,
    },
    /// Spawn a new session in the daemon.
    SpawnSession {
        /// Optional unique session name.
        name: Option<String>,
        /// Command and arguments (`empty` defaults to `$SHELL`).
        command: Vec<String>,
    },
    /// Terminate a running session's process group.
    KillSession(SessionId),
    /// Remove a session from the daemon registry.
    RemoveSession {
        /// Target session ID.
        target: SessionId,
        /// Whether to force-kill if still running.
        force: bool,
    },
    /// Load persisted sessions and teams into the History overlay.
    LoadHistory,
    /// Revive a single persisted historical session via the live daemon.
    ReviveSession(SessionId),
    /// Revive an entire persisted historical team (lead first, then workers) via the live daemon.
    ReviveTeam(String),
}

/// Pure, testable UI state for the `wells` terminal dashboard.
#[derive(Debug, Clone)]
pub struct DashboardState {
    socket_label: String,
    registry: AgentRegistry,
    sessions: Vec<SessionInfo>,
    tree_rows: Vec<TreeRow>,
    selected_id: Option<SessionId>,
    preview_session_id: Option<SessionId>,
    preview_content: String,
    preview_lines: usize,
    preview_truncated: bool,
    inspector_open: bool,
    git_cache: HashMap<String, GitSummary>,
    selected_timeline_session_id: Option<SessionId>,
    selected_timeline: Vec<TimelineEntry>,
    history_sessions: Vec<SessionRecord>,
    history_teams: Vec<TeamRecord>,
    now_ms: u64,
    mode: InputMode,
    banner: Option<String>,
    daemon_connected: bool,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self::new("")
    }
}

impl DashboardState {
    /// Creates an empty dashboard state labeled with the target Unix socket path, using the
    /// deterministic built-in [`AgentRegistry`].
    pub fn new(socket_label: impl Into<String>) -> Self {
        Self::with_registry(socket_label, AgentRegistry::builtin())
    }

    /// Creates an empty dashboard state configured with an explicit [`AgentRegistry`]
    /// (e.g., `AgentRegistry::load_default()` when connected to a live daemon).
    pub fn with_registry(socket_label: impl Into<String>, registry: AgentRegistry) -> Self {
        Self {
            socket_label: socket_label.into(),
            registry,
            sessions: Vec::new(),
            tree_rows: Vec::new(),
            selected_id: None,
            preview_session_id: None,
            preview_content: String::new(),
            preview_lines: 0,
            preview_truncated: false,
            inspector_open: false,
            git_cache: HashMap::new(),
            selected_timeline_session_id: None,
            selected_timeline: Vec::new(),
            history_sessions: Vec::new(),
            history_teams: Vec::new(),
            now_ms: wells_core::now_epoch_ms(),
            mode: InputMode::Normal,
            banner: None,
            daemon_connected: true,
        }
    }

    /// Display label for the connected daemon Unix socket.
    pub fn socket_label(&self) -> &str {
        &self.socket_label
    }

    /// Active coding-agent adapter registry used for icons, colors, and resume synthesis.
    pub fn registry(&self) -> &AgentRegistry {
        &self.registry
    }

    /// Replaces the active [`AgentRegistry`].
    pub fn set_registry(&mut self, registry: AgentRegistry) {
        self.registry = registry;
    }

    /// Sessions sorted in Attention Inbox priority order.
    pub fn sessions(&self) -> &[SessionInfo] {
        &self.sessions
    }

    /// Deterministic Team Tree rows (team headers, lead/worker nodes, and solo sessions).
    pub fn tree_rows(&self) -> &[TreeRow] {
        &self.tree_rows
    }

    /// Currently selected session ID, if any.
    pub fn selected_id(&self) -> Option<&SessionId> {
        self.selected_id.as_ref()
    }

    /// Currently selected [`SessionInfo`], if any.
    pub fn selected_session(&self) -> Option<&SessionInfo> {
        let id = self.selected_id.as_ref()?;
        self.sessions.iter().find(|s| &s.id == id)
    }

    /// Looks up any tracked live session by ID.
    pub fn session_by_id(&self, id: &SessionId) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| &s.id == id)
    }

    /// Index of the currently selected session in [`Self::sessions`], if any.
    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected_id.as_ref()?;
        self.sessions.iter().position(|s| &s.id == id)
    }

    /// Index of the currently selected session inside [`Self::tree_rows`], if any.
    pub fn selected_tree_row_index(&self) -> Option<usize> {
        let id = self.selected_id.as_ref()?;
        self.tree_rows
            .iter()
            .position(|row| row.session_id() == Some(id))
    }

    /// Session ID that the current terminal preview corresponds to.
    pub fn preview_session_id(&self) -> Option<&SessionId> {
        self.preview_session_id.as_ref()
    }

    /// Latest rendered VT100 terminal preview text for the selected session.
    pub fn preview_content(&self) -> &str {
        &self.preview_content
    }

    /// Number of lines in the current terminal preview snapshot.
    pub fn preview_lines(&self) -> usize {
        self.preview_lines
    }

    /// Whether the current terminal preview was truncated by the scrollback buffer.
    pub fn preview_truncated(&self) -> bool {
        self.preview_truncated
    }

    /// Returns `true` when the right-side Agent Inspector Panel is open.
    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    /// Sets visibility of the right-side Agent Inspector Panel.
    pub fn set_inspector_open(&mut self, open: bool) {
        self.inspector_open = open;
    }

    /// Toggles the right-side Agent Inspector Panel.
    pub fn toggle_inspector(&mut self) {
        self.inspector_open = !self.inspector_open;
    }

    /// Returns the cached [`GitSummary`] for `dir`, if already fetched off the render loop.
    pub fn git_summary_for(&self, dir: &str) -> Option<&GitSummary> {
        self.git_cache.get(dir)
    }

    /// Stores a [`GitSummary`] fetched by a background task for `dir`.
    pub fn set_git_summary(&mut self, dir: impl Into<String>, summary: GitSummary) {
        self.git_cache.insert(dir.into(), summary);
    }

    /// Returns the effective git directory inspected for `session` (`worktree_path` or `cwd`).
    pub fn effective_git_dir(session: &SessionInfo) -> &str {
        session
            .meta
            .worktree_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or(session.cwd.as_str())
    }

    /// Session ID associated with the currently loaded audit timeline snapshot.
    pub fn selected_timeline_session_id(&self) -> Option<&SessionId> {
        self.selected_timeline_session_id.as_ref()
    }

    /// Recent audit timeline entries for the selected session.
    pub fn selected_timeline(&self) -> &[TimelineEntry] {
        &self.selected_timeline
    }

    /// Updates the cached audit timeline for `session_id`.
    pub fn set_selected_timeline(&mut self, session_id: SessionId, entries: Vec<TimelineEntry>) {
        self.selected_timeline_session_id = Some(session_id);
        self.selected_timeline = entries;
    }

    /// Current wall-clock timestamp (UNIX epoch ms) used for rendering `Needs You` wait timers.
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Updates the clock timestamp used for wait duration formatting (purely injectable in tests).
    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    /// Persisted historical session records loaded for the History & Revive overlay.
    pub fn history_sessions(&self) -> &[SessionRecord] {
        &self.history_sessions
    }

    /// Persisted historical team records loaded for the History & Revive overlay.
    pub fn history_teams(&self) -> &[TeamRecord] {
        &self.history_teams
    }

    /// Populates persisted history sessions and teams for the History & Revive overlay and clamps
    /// the current overlay selection index if open.
    pub fn set_history_data(&mut self, sessions: Vec<SessionRecord>, teams: Vec<TeamRecord>) {
        self.history_sessions = sessions;
        self.history_teams = teams;
        self.clamp_history_selection();
    }

    /// Returns historical sessions matching the case-insensitive search `query`.
    pub fn filtered_history_sessions(&self, query: &str) -> Vec<&SessionRecord> {
        let needle = query.trim().to_ascii_lowercase();
        self.history_sessions
            .iter()
            .filter(|rec| {
                if needle.is_empty() {
                    return true;
                }
                let matches_opt = |opt: Option<&str>| {
                    opt.is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                };
                rec.id.as_str().to_ascii_lowercase().contains(&needle)
                    || matches_opt(rec.name.as_deref())
                    || rec.cwd.to_ascii_lowercase().contains(&needle)
                    || matches_opt(rec.meta.agent_kind.as_ref().map(AgentKind::as_str))
                    || matches_opt(rec.meta.team_name.as_deref())
                    || matches_opt(rec.meta.team_id.as_deref())
                    || matches_opt(rec.meta.agent_session_hash.as_deref())
                    || matches_opt(rec.meta.task_summary.as_deref())
                    || rec.command.join(" ").to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Returns historical teams matching the case-insensitive search `query`.
    pub fn filtered_history_teams(&self, query: &str) -> Vec<&TeamRecord> {
        let needle = query.trim().to_ascii_lowercase();
        self.history_teams
            .iter()
            .filter(|team| {
                if needle.is_empty() {
                    return true;
                }
                team.team_id.to_ascii_lowercase().contains(&needle)
                    || team.name.to_ascii_lowercase().contains(&needle)
                    || team.cwd.to_ascii_lowercase().contains(&needle)
                    || team
                        .notes
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Resolves the [`AgentBadge`] (kind, display name, glyph, brand hex color) for `session`.
    pub fn agent_badge_for(&self, session: &SessionInfo) -> AgentBadge {
        self.agent_badge_from_parts(session.meta.agent_kind.as_ref(), &session.command)
    }

    /// Resolves the [`AgentBadge`] from an optional [`AgentKind`] and command vector.
    pub fn agent_badge_from_parts(
        &self,
        kind: Option<&AgentKind>,
        command: &[String],
    ) -> AgentBadge {
        let resolved_kind = kind
            .cloned()
            .unwrap_or_else(|| self.registry.detect_from_command(command));
        if let Some(adapter) = self.registry.get(&resolved_kind) {
            AgentBadge {
                kind: adapter.kind.clone(),
                display_name: adapter.display_name.clone(),
                icon_glyph: adapter.icon_glyph.clone(),
                accent_hex: adapter.accent_hex.clone(),
            }
        } else {
            let label = resolved_kind.as_str().to_owned();
            AgentBadge {
                kind: resolved_kind,
                display_name: label,
                icon_glyph: "●".to_owned(),
                accent_hex: "#64748B".to_owned(),
            }
        }
    }

    /// Synthesizes the native resume command (and whether a native hash was used) for `session`.
    pub fn resume_command_for(&self, session: &SessionInfo) -> (Vec<String>, bool) {
        let hash = session
            .meta
            .agent_session_hash
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty());
        let resolved_kind = session
            .meta
            .agent_kind
            .clone()
            .unwrap_or_else(|| self.registry.detect_from_command(&session.command));
        let adapter_supports_resume = self
            .registry
            .get(&resolved_kind)
            .is_some_and(|a| !a.resume_args.is_empty());
        let used_native_hash = hash.is_some() && adapter_supports_resume;
        let cmd =
            self.registry
                .build_resume_command_for(Some(&resolved_kind), &session.command, hash);
        (cmd, used_native_hash)
    }

    /// Returns all running sessions currently needing human attention (`Blocked` or
    /// `attention.is_some()`), sorted oldest-waiting first.
    pub fn needs_you_sessions(&self) -> Vec<&SessionInfo> {
        let mut items: Vec<(u64, u64, &SessionInfo)> = self
            .sessions
            .iter()
            .filter(|s| session_needs_you(s))
            .map(|s| (attention_since_ms(s), s.created_at_ms, s))
            .collect();
        items.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.id.cmp(&b.2.id))
        });
        items.into_iter().map(|(_, _, s)| s).collect()
    }

    /// Current keyboard input mode.
    pub fn mode(&self) -> &InputMode {
        &self.mode
    }

    /// Transient status banner shown in the footer, if any.
    pub fn banner(&self) -> Option<&str> {
        self.banner.as_deref()
    }

    /// Whether the event subscription to the daemon is currently connected.
    pub fn daemon_connected(&self) -> bool {
        self.daemon_connected
    }

    /// Updates the daemon connection indicator.
    pub fn set_daemon_connected(&mut self, connected: bool) {
        self.daemon_connected = connected;
    }

    /// Sets a transient status message displayed in the footer.
    pub fn set_banner(&mut self, msg: impl Into<String>) {
        self.banner = Some(msg.into());
    }

    /// Clears the transient footer banner.
    pub fn clear_banner(&mut self) {
        self.banner = None;
    }

    /// Replaces the tracked session list, rebuilds the Team Tree, and preserves selection.
    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>) {
        let previous_selected = self.selected_id.clone();
        self.sessions = sessions;
        self.sort_and_reconcile_selection();
        if self.selected_id != previous_selected {
            self.clear_preview();
            self.clear_timeline();
        }
    }

    /// Applies a single real-time [`DaemonEvent`] while keeping selection stable across re-sorts.
    pub fn apply_event(&mut self, event: &DaemonEvent) {
        let previous_selected = self.selected_id.clone();
        match event {
            DaemonEvent::SessionSpawned { session, .. } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    self.sessions.push(session.clone());
                }
            }
            DaemonEvent::SessionStatusChanged {
                session_id,
                name,
                current,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.status = current.clone();
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
                }
            }
            DaemonEvent::SessionMetaUpdated {
                session_id,
                name,
                meta,
                labels,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.meta = meta.clone();
                    if let Some(updated_labels) = labels {
                        existing.labels = updated_labels.clone();
                    }
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
                }
            }
            DaemonEvent::SessionExited {
                session_id,
                name,
                exit_code,
                signal,
                timestamp_ms,
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.process = ProcessState::Exited {
                        exit_code: *exit_code,
                        signal: signal.clone(),
                        exited_at_ms: *timestamp_ms,
                    };
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
                }
            }
            DaemonEvent::SessionRemoved { session_id, .. } => {
                self.sessions.retain(|s| &s.id != session_id);
            }
        }

        self.sort_and_reconcile_selection();
        if self.selected_id != previous_selected {
            self.clear_preview();
            self.clear_timeline();
        }
    }

    /// Updates the terminal preview buffer for `session_id`.
    pub fn set_preview(
        &mut self,
        session_id: SessionId,
        content: String,
        lines: usize,
        truncated: bool,
    ) {
        self.preview_session_id = Some(session_id);
        self.preview_content = content;
        self.preview_lines = lines;
        self.preview_truncated = truncated;
    }

    /// Explicitly selects a session by ID if present in the session list.
    pub fn select_by_id(&mut self, id: &SessionId) -> bool {
        if self.sessions.iter().any(|s| &s.id == id) {
            if self.selected_id.as_ref() != Some(id) {
                self.selected_id = Some(id.clone());
                self.clear_preview();
                self.clear_timeline();
            }
            true
        } else {
            false
        }
    }

    /// Selectable session IDs in visual Team Tree order (headers excluded).
    pub fn selectable_session_ids(&self) -> Vec<&SessionId> {
        self.tree_rows
            .iter()
            .filter_map(TreeRow::session_id)
            .collect()
    }

    /// Moves selection one session down in the Team Tree (skipping headers, clamped at end).
    pub fn select_next(&mut self) {
        let ordered: Vec<SessionId> = self.selectable_session_ids().into_iter().cloned().collect();
        if ordered.is_empty() {
            self.selected_id = None;
            self.clear_preview();
            self.clear_timeline();
            return;
        }
        let next_idx = match self
            .selected_id
            .as_ref()
            .and_then(|id| ordered.iter().position(|item| item == id))
        {
            Some(idx) => (idx + 1).min(ordered.len() - 1),
            None => 0,
        };
        let next_id = ordered[next_idx].clone();
        if self.selected_id.as_ref() != Some(&next_id) {
            self.selected_id = Some(next_id);
            self.clear_preview();
            self.clear_timeline();
        }
    }

    /// Moves selection one session up in the Team Tree (skipping headers, clamped at start).
    pub fn select_prev(&mut self) {
        let ordered: Vec<SessionId> = self.selectable_session_ids().into_iter().cloned().collect();
        if ordered.is_empty() {
            self.selected_id = None;
            self.clear_preview();
            self.clear_timeline();
            return;
        }
        let prev_idx = match self
            .selected_id
            .as_ref()
            .and_then(|id| ordered.iter().position(|item| item == id))
        {
            Some(idx) => idx.saturating_sub(1),
            None => 0,
        };
        let prev_id = ordered[prev_idx].clone();
        if self.selected_id.as_ref() != Some(&prev_id) {
            self.selected_id = Some(prev_id);
            self.clear_preview();
            self.clear_timeline();
        }
    }

    /// Cycles selection to the next session in the Team Tree, wrapping from last to first.
    pub fn select_next_wrapping(&mut self) {
        let ordered: Vec<SessionId> = self.selectable_session_ids().into_iter().cloned().collect();
        if ordered.is_empty() {
            return;
        }
        let next_idx = match self
            .selected_id
            .as_ref()
            .and_then(|id| ordered.iter().position(|item| item == id))
        {
            Some(idx) => (idx + 1) % ordered.len(),
            None => 0,
        };
        let next_id = ordered[next_idx].clone();
        if self.selected_id.as_ref() != Some(&next_id) {
            self.selected_id = Some(next_id);
            self.clear_preview();
            self.clear_timeline();
        }
    }

    /// Selects the 1-based Nth selectable session in the Team Tree (`1`..=`9`).
    pub fn select_nth(&mut self, one_based: usize) -> bool {
        if one_based == 0 {
            return false;
        }
        let target = self
            .selectable_session_ids()
            .get(one_based - 1)
            .copied()
            .cloned();
        match target {
            Some(id) => self.select_by_id(&id),
            None => false,
        }
    }

    /// Computes Attention Inbox summary counts across all tracked sessions.
    pub fn attention_counts(&self) -> AttentionCounts {
        let mut counts = AttentionCounts {
            total: self.sessions.len(),
            ..AttentionCounts::default()
        };
        for session in &self.sessions {
            if session.process.is_exited() {
                counts.exited += 1;
            } else if session_needs_you(session) {
                counts.blocked += 1;
            } else {
                match session.status.state {
                    AgentState::Blocked => counts.blocked += 1,
                    AgentState::Error => counts.error += 1,
                    AgentState::Working => counts.working += 1,
                    AgentState::Done => counts.done += 1,
                    AgentState::Idle => counts.idle += 1,
                }
            }
        }
        counts
    }

    /// Pure keyboard event reducer mapping a [`KeyEvent`] to state updates and an [`Action`].
    pub fn handle_key_event(&mut self, key: KeyEvent) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return Action::Quit;
        }

        match &self.mode {
            InputMode::Normal => self.handle_normal_key(key),
            InputMode::QuickReply { .. } => self.handle_quick_reply_key(key),
            InputMode::NewSession { .. } => self.handle_new_session_key(key),
            InputMode::History(_) => self.handle_history_key(key),
            InputMode::Help => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter => {
                        self.mode = InputMode::Normal;
                    }
                    _ => {}
                }
                Action::None
            }
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
        {
            return Action::Refresh;
        }

        match key.code {
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char('j') | KeyCode::Down => {
                self.select_next();
                Action::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.select_prev();
                Action::None
            }
            KeyCode::Tab => {
                self.select_next_wrapping();
                Action::None
            }
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as usize) - ('0' as usize);
                if !self.select_nth(idx) {
                    self.set_banner(format!("No session at slot #{idx}"));
                }
                Action::None
            }
            KeyCode::Enter | KeyCode::Char('a') => match self.selected_session() {
                Some(session) if !session.process.is_exited() => Action::Attach(session.id.clone()),
                Some(_) => {
                    self.set_banner("Cannot attach: selected session has exited");
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('r') => self.open_quick_reply(true),
            KeyCode::Char('s') => self.open_quick_reply(false),
            KeyCode::Char('i') => {
                self.toggle_inspector();
                Action::None
            }
            KeyCode::Char('H') => {
                self.mode = InputMode::History(HistoryOverlayState::default());
                self.clear_banner();
                Action::LoadHistory
            }
            KeyCode::Char('n') => {
                self.mode = InputMode::NewSession {
                    name: String::new(),
                    command: String::new(),
                    focus_command: false,
                };
                self.clear_banner();
                Action::None
            }
            KeyCode::Char('K') => match self.selected_session() {
                Some(session) if !session.process.is_exited() => {
                    Action::KillSession(session.id.clone())
                }
                Some(_) => {
                    self.set_banner("Session has already exited");
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('d') => match self.selected_session() {
                Some(session) if session.process.is_exited() => Action::RemoveSession {
                    target: session.id.clone(),
                    force: false,
                },
                Some(_) => {
                    self.set_banner(
                        "Cannot remove running session: press Shift+K to kill it first",
                    );
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('R') | KeyCode::F(5) => Action::Refresh,
            KeyCode::Char('?') => {
                self.mode = InputMode::Help;
                Action::None
            }
            _ => Action::None,
        }
    }

    fn open_quick_reply(&mut self, prefer_needs_you: bool) -> Action {
        let target_session = if prefer_needs_you {
            match self.selected_session() {
                Some(selected) if session_needs_you(selected) => Some(selected),
                _ => self
                    .needs_you_sessions()
                    .into_iter()
                    .next()
                    .or_else(|| self.selected_session().filter(|s| !s.process.is_exited())),
            }
        } else {
            self.selected_session().filter(|s| !s.process.is_exited())
        };

        if let Some(session) = target_session {
            let target = session.id.clone();
            let choices = session
                .status
                .attention
                .as_ref()
                .map(|a| a.choices.clone())
                .unwrap_or_default();
            self.select_by_id(&target);
            self.mode = InputMode::QuickReply {
                target,
                buffer: String::new(),
                choices,
            };
            self.clear_banner();
            return Action::None;
        }

        if self
            .selected_session()
            .is_some_and(|s| s.process.is_exited())
        {
            self.set_banner("Cannot send reply: selected session has exited");
        } else {
            self.set_banner("No running session available for quick reply");
        }
        Action::None
    }

    fn handle_quick_reply_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                Action::None
            }
            KeyCode::Enter => {
                let (target, text) = match std::mem::replace(&mut self.mode, InputMode::Normal) {
                    InputMode::QuickReply { target, buffer, .. } => (target, buffer),
                    _ => return Action::None,
                };
                if text.is_empty() {
                    self.set_banner("Quick reply cancelled (empty message)");
                    return Action::None;
                }
                match self.session_by_id(&target) {
                    Some(session) if !session.process.is_exited() => {
                        Action::QuickReply { target, text }
                    }
                    Some(_) => {
                        self.set_banner("Cannot send reply: target session has exited");
                        Action::None
                    }
                    None => {
                        self.set_banner("Target session is no longer available");
                        Action::None
                    }
                }
            }
            KeyCode::Backspace => {
                if let InputMode::QuickReply { buffer, .. } = &mut self.mode {
                    buffer.pop();
                }
                Action::None
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                // When buffer is empty and numbered choices exist, pressing 1..9 submits the choice.
                if let InputMode::QuickReply {
                    target,
                    buffer,
                    choices,
                } = &mut self.mode
                {
                    if buffer.is_empty() && !choices.is_empty() && matches!(c, '1'..='9') {
                        let idx = (c as usize) - ('1' as usize);
                        if let Some(choice) = choices.get(idx).cloned() {
                            let target_id = target.clone();
                            self.mode = InputMode::Normal;
                            return match self.session_by_id(&target_id) {
                                Some(session) if !session.process.is_exited() => {
                                    Action::QuickReply {
                                        target: target_id,
                                        text: choice,
                                    }
                                }
                                Some(_) => {
                                    self.set_banner("Cannot send reply: target session has exited");
                                    Action::None
                                }
                                None => {
                                    self.set_banner("Target session is no longer available");
                                    Action::None
                                }
                            };
                        }
                    }
                    buffer.push(c);
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_new_session_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                Action::None
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                if let InputMode::NewSession { focus_command, .. } = &mut self.mode {
                    *focus_command = !*focus_command;
                }
                Action::None
            }
            KeyCode::Enter => {
                let (raw_name, raw_command) =
                    match std::mem::replace(&mut self.mode, InputMode::Normal) {
                        InputMode::NewSession { name, command, .. } => (name, command),
                        _ => (String::new(), String::new()),
                    };
                let trimmed_name = raw_name.trim();
                let name = (!trimmed_name.is_empty()).then(|| trimmed_name.to_owned());
                let command = parse_command_line(&raw_command);
                Action::SpawnSession { name, command }
            }
            KeyCode::Backspace => {
                if let InputMode::NewSession {
                    name,
                    command,
                    focus_command,
                } = &mut self.mode
                {
                    if *focus_command {
                        command.pop();
                    } else {
                        name.pop();
                    }
                }
                Action::None
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let InputMode::NewSession {
                    name,
                    command,
                    focus_command,
                } = &mut self.mode
                {
                    if *focus_command {
                        command.push(c);
                    } else {
                        name.push(c);
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_history_key(&mut self, key: KeyEvent) -> Action {
        let InputMode::History(ref overlay) = self.mode else {
            return Action::None;
        };
        let tab = overlay.tab;
        let query = overlay.query.clone();
        let selected = overlay.selected;
        let filter_focused = overlay.filter_focused;
        let item_count = match tab {
            HistoryTab::Sessions => self.filtered_history_sessions(&query).len(),
            HistoryTab::Teams => self.filtered_history_teams(&query).len(),
        };

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
            if let InputMode::History(ref mut st) = self.mode {
                st.query.clear();
                st.selected = 0;
            }
            return Action::None;
        }

        match key.code {
            KeyCode::Esc => {
                if filter_focused {
                    if let InputMode::History(ref mut st) = self.mode {
                        st.filter_focused = false;
                    }
                } else {
                    self.mode = InputMode::Normal;
                }
                Action::None
            }
            KeyCode::Tab | KeyCode::BackTab => {
                if let InputMode::History(ref mut st) = self.mode {
                    st.tab = st.tab.toggle();
                    st.selected = 0;
                }
                Action::None
            }
            KeyCode::Down => {
                if let InputMode::History(ref mut st) = self.mode
                    && item_count > 0
                {
                    st.selected = (st.selected + 1).min(item_count - 1);
                }
                Action::None
            }
            KeyCode::Up => {
                if let InputMode::History(ref mut st) = self.mode {
                    st.selected = st.selected.saturating_sub(1);
                }
                Action::None
            }
            KeyCode::Char('j') if !filter_focused => {
                if let InputMode::History(ref mut st) = self.mode
                    && item_count > 0
                {
                    st.selected = (st.selected + 1).min(item_count - 1);
                }
                Action::None
            }
            KeyCode::Char('k') if !filter_focused => {
                if let InputMode::History(ref mut st) = self.mode {
                    st.selected = st.selected.saturating_sub(1);
                }
                Action::None
            }
            KeyCode::Char('/') if !filter_focused => {
                if let InputMode::History(ref mut st) = self.mode {
                    st.filter_focused = true;
                }
                Action::None
            }
            KeyCode::Backspace => {
                if let InputMode::History(ref mut st) = self.mode {
                    st.query.pop();
                }
                self.clamp_history_selection();
                Action::None
            }
            KeyCode::Enter => {
                if item_count == 0 {
                    self.set_banner("No matching history item to revive");
                    return Action::None;
                }
                let clamped = selected.min(item_count - 1);
                match tab {
                    HistoryTab::Sessions => {
                        let target_id = self.filtered_history_sessions(&query)[clamped].id.clone();
                        self.mode = InputMode::Normal;
                        Action::ReviveSession(target_id)
                    }
                    HistoryTab::Teams => {
                        let team_id = self.filtered_history_teams(&query)[clamped].team_id.clone();
                        self.mode = InputMode::Normal;
                        Action::ReviveTeam(team_id)
                    }
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let InputMode::History(ref mut st) = self.mode {
                    // Typing any character (other than j/k when unfocused) filters live!
                    st.filter_focused = true;
                    st.query.push(c);
                }
                self.clamp_history_selection();
                Action::None
            }
            _ => Action::None,
        }
    }

    fn clamp_history_selection(&mut self) {
        let InputMode::History(ref overlay) = self.mode else {
            return;
        };
        let count = match overlay.tab {
            HistoryTab::Sessions => self.filtered_history_sessions(&overlay.query).len(),
            HistoryTab::Teams => self.filtered_history_teams(&overlay.query).len(),
        };
        if let InputMode::History(ref mut st) = self.mode {
            if count == 0 {
                st.selected = 0;
            } else if st.selected >= count {
                st.selected = count - 1;
            }
        }
    }

    fn clear_preview(&mut self) {
        self.preview_session_id = None;
        self.preview_content.clear();
        self.preview_lines = 0;
        self.preview_truncated = false;
    }

    fn clear_timeline(&mut self) {
        self.selected_timeline_session_id = None;
        self.selected_timeline.clear();
    }

    fn sort_and_reconcile_selection(&mut self) {
        self.sessions.sort_by(compare_attention_priority);
        self.tree_rows = build_team_tree(&self.sessions);

        let selection_valid = self
            .selected_id
            .as_ref()
            .is_some_and(|id| self.sessions.iter().any(|s| &s.id == id));

        if !selection_valid {
            self.selected_id = self.tree_rows.iter().find_map(TreeRow::session_id).cloned();
        }
    }
}

/// Returns `true` when `session` is live and currently waiting on human attention.
pub fn session_needs_you(session: &SessionInfo) -> bool {
    !session.process.is_exited()
        && (session.status.state == AgentState::Blocked || session.status.attention.is_some())
}

/// Returns the UNIX epoch timestamp (ms) when `session` began waiting on human attention.
pub fn attention_since_ms(session: &SessionInfo) -> u64 {
    session
        .status
        .attention
        .as_ref()
        .map(|attn| attn.since_ms)
        .unwrap_or(session.status.updated_at_ms)
}

/// Formats a wait duration in milliseconds into a compact human-readable string
/// (e.g., `12s`, `2m 5s`, `1h 3m`).
pub fn format_wait_duration(wait_ms: u64) -> String {
    let total_secs = wait_ms / 1_000;
    if total_secs < 60 {
        format!("{total_secs}s")
    } else if total_secs < 3_600 {
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins}m {secs}s")
    } else {
        let hours = total_secs / 3_600;
        let mins = (total_secs % 3_600) / 60;
        format!("{hours}h {mins}m")
    }
}

/// Builds the deterministic Team Tree rows from `sessions` (assumed sorted by
/// [`compare_attention_priority`]).
///
/// Grouping & ordering rules:
/// 1. Sessions with `team_id` or `team_name` are grouped per team; teams containing at least one
///    `Needs You` member sort first, then alphabetically by team name (tie-broken by `team_id`).
/// 2. Inside each team, the `LEAD` node appears first (depth 0), followed by indented `├─` / `└─`
///    worker nodes honoring nested `parent_session_id` relationships.
/// 3. Standalone sessions without team metadata are grouped under `Solo Sessions`.
pub fn build_team_tree(sessions: &[SessionInfo]) -> Vec<TreeRow> {
    if sessions.is_empty() {
        return Vec::new();
    }

    struct TeamBucket<'a> {
        team_id: String,
        team_name: String,
        members: Vec<&'a SessionInfo>,
    }

    let mut team_map: BTreeMap<String, TeamBucket<'_>> = BTreeMap::new();
    let mut solo_sessions: Vec<&SessionInfo> = Vec::new();

    for session in sessions {
        let team_id = session
            .meta
            .team_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let team_name = session
            .meta
            .team_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match (team_id, team_name) {
            (Some(tid), tname) => {
                let entry = team_map
                    .entry(tid.to_owned())
                    .or_insert_with(|| TeamBucket {
                        team_id: tid.to_owned(),
                        team_name: tname.unwrap_or(tid).to_owned(),
                        members: Vec::new(),
                    });
                if let Some(name) = tname
                    && entry.team_name == entry.team_id
                {
                    entry.team_name = name.to_owned();
                }
                entry.members.push(session);
            }
            (None, Some(tname)) => {
                let entry = team_map
                    .entry(tname.to_owned())
                    .or_insert_with(|| TeamBucket {
                        team_id: tname.to_owned(),
                        team_name: tname.to_owned(),
                        members: Vec::new(),
                    });
                entry.members.push(session);
            }
            (None, None) => solo_sessions.push(session),
        }
    }

    let mut teams: Vec<TeamBucket<'_>> = team_map.into_values().collect();
    teams.sort_by(|a, b| {
        let a_needs = a.members.iter().any(|s| session_needs_you(s));
        let b_needs = b.members.iter().any(|s| session_needs_you(s));
        b_needs
            .cmp(&a_needs)
            .then_with(|| {
                a.team_name
                    .to_ascii_lowercase()
                    .cmp(&b.team_name.to_ascii_lowercase())
            })
            .then_with(|| a.team_id.cmp(&b.team_id))
    });

    let mut rows =
        Vec::with_capacity(sessions.len() + teams.len() + usize::from(!solo_sessions.is_empty()));

    for bucket in teams {
        let needs_you_count = bucket
            .members
            .iter()
            .filter(|s| session_needs_you(s))
            .count();
        let running_count = bucket
            .members
            .iter()
            .filter(|s| !s.process.is_exited())
            .count();
        let total_count = bucket.members.len();

        rows.push(TreeRow::TeamHeader {
            team_id: bucket.team_id,
            team_name: bucket.team_name,
            needs_you_count,
            running_count,
            total_count,
        });

        let mut sorted_members = bucket.members;
        sorted_members.sort_by(|a, b| compare_attention_priority(a, b));

        // Pick primary Team Lead (first Lead by attention priority).
        let lead_pos = sorted_members
            .iter()
            .position(|s| s.meta.role == TeamRole::Lead);
        let lead = lead_pos.map(|idx| sorted_members.remove(idx));

        if let Some(lead_session) = lead {
            rows.push(TreeRow::Session {
                session_id: lead_session.id.clone(),
                depth: 0,
                is_lead: true,
                tree_prefix: String::new(),
            });
        }

        // Build parent -> children map among workers (respecting parent_session_id nesting).
        let worker_ids: HashSet<&SessionId> = sorted_members.iter().map(|s| &s.id).collect();
        let mut children_by_parent: HashMap<&SessionId, Vec<&SessionInfo>> = HashMap::new();
        let mut top_level_workers: Vec<&SessionInfo> = Vec::new();

        for worker in &sorted_members {
            match worker.meta.parent_session_id.as_ref() {
                Some(parent_id) if worker_ids.contains(parent_id) && parent_id != &worker.id => {
                    children_by_parent
                        .entry(parent_id)
                        .or_default()
                        .push(*worker);
                }
                _ => top_level_workers.push(*worker),
            }
        }

        let mut visited: HashSet<&SessionId> = HashSet::new();

        #[allow(clippy::too_many_arguments)]
        fn emit_worker<'a>(
            worker: &'a SessionInfo,
            depth: usize,
            is_last: bool,
            ancestor_has_more: &[bool],
            children_by_parent: &HashMap<&'a SessionId, Vec<&'a SessionInfo>>,
            visited: &mut HashSet<&'a SessionId>,
            rows: &mut Vec<TreeRow>,
        ) {
            if !visited.insert(&worker.id) {
                return;
            }
            let mut prefix = String::new();
            for &has_more in ancestor_has_more {
                if has_more {
                    prefix.push_str("│  ");
                } else {
                    prefix.push_str("   ");
                }
            }
            prefix.push_str(if is_last { "└─ " } else { "├─ " });

            rows.push(TreeRow::Session {
                session_id: worker.id.clone(),
                depth,
                is_lead: false,
                tree_prefix: prefix,
            });

            if let Some(children) = children_by_parent.get(&worker.id) {
                let mut next_ancestors = ancestor_has_more.to_vec();
                next_ancestors.push(!is_last);
                let len = children.len();
                for (idx, child) in children.iter().enumerate() {
                    emit_worker(
                        child,
                        depth + 1,
                        idx + 1 == len,
                        &next_ancestors,
                        children_by_parent,
                        visited,
                        rows,
                    );
                }
            }
        }

        let top_len = top_level_workers.len();
        for (idx, worker) in top_level_workers.into_iter().enumerate() {
            emit_worker(
                worker,
                1,
                idx + 1 == top_len,
                &[],
                &children_by_parent,
                &mut visited,
                &mut rows,
            );
        }

        // Defensively emit any cyclic workers so no session is ever dropped.
        let remaining: Vec<&SessionInfo> = sorted_members
            .into_iter()
            .filter(|w| !visited.contains(&w.id))
            .collect();
        let rem_len = remaining.len();
        for (idx, worker) in remaining.into_iter().enumerate() {
            emit_worker(
                worker,
                1,
                idx + 1 == rem_len,
                &[],
                &children_by_parent,
                &mut visited,
                &mut rows,
            );
        }
    }

    if !solo_sessions.is_empty() {
        solo_sessions.sort_by(|a, b| compare_attention_priority(a, b));
        let needs_you_count = solo_sessions
            .iter()
            .filter(|s| session_needs_you(s))
            .count();
        let running_count = solo_sessions
            .iter()
            .filter(|s| !s.process.is_exited())
            .count();
        rows.push(TreeRow::SoloHeader {
            needs_you_count,
            running_count,
            total_count: solo_sessions.len(),
        });
        for session in solo_sessions {
            rows.push(TreeRow::Session {
                session_id: session.id.clone(),
                depth: 0,
                is_lead: false,
                tree_prefix: String::new(),
            });
        }
    }

    rows
}

/// Priority rank for Attention Inbox ordering (lower value = higher priority).
///
/// Order: live `Blocked` / `Needs You` (0) < live `Error` (1) < live `Working` (2) < live `Done` (3)
/// < live `Idle` (4) < `Exited` (5).
pub(crate) fn attention_rank(session: &SessionInfo) -> u8 {
    if session.process.is_exited() {
        return 5;
    }
    if session_needs_you(session) {
        return 0;
    }
    match session.status.state {
        AgentState::Blocked => 0,
        AgentState::Error => 1,
        AgentState::Working => 2,
        AgentState::Done => 3,
        AgentState::Idle => 4,
    }
}

/// Comparator implementing Attention Inbox ordering:
/// live `Blocked` > live `Error` > live `Working` > live `Done` > live `Idle` > `Exited`,
/// breaking ties by `status.updated_at_ms` desc -> `created_at_ms` desc -> `id` asc.
pub fn compare_attention_priority(a: &SessionInfo, b: &SessionInfo) -> Ordering {
    attention_rank(a)
        .cmp(&attention_rank(b))
        .then_with(|| b.status.updated_at_ms.cmp(&a.status.updated_at_ms))
        .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
        .then_with(|| a.id.cmp(&b.id))
}

/// Splits a simple command line string into argv tokens, supporting single and double quotes.
pub fn parse_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            has_token = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }

    if has_token {
        args.push(current);
    }

    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_core::SESSION_RECORD_SCHEMA_VERSION;
    use wells_protocol::{AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, SessionMeta};

    fn make_session(
        id: &str,
        name: Option<&str>,
        process: ProcessState,
        state: AgentState,
        updated_at_ms: u64,
        created_at_ms: u64,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: name.map(str::to_owned),
            labels: std::collections::BTreeMap::new(),
            command: vec!["/bin/sh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process,
            status: AgentStatus {
                state,
                app: Some("claude".into()),
                message: None,
                updated_at_ms,
                attention: None,
            },
            meta: SessionMeta::default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_team_session(
        id: &str,
        name: &str,
        kind: AgentKind,
        team_id: &str,
        team_name: &str,
        role: TeamRole,
        parent: Option<&str>,
        state: AgentState,
    ) -> SessionInfo {
        let mut s = make_session(
            id,
            Some(name),
            ProcessState::Running { pid: 100 },
            state,
            500,
            100,
        );
        s.command = vec![kind.as_str().to_owned()];
        s.meta = SessionMeta {
            agent_kind: Some(kind),
            team_id: Some(team_id.to_owned()),
            team_name: Some(team_name.to_owned()),
            role,
            parent_session_id: parent.map(SessionId::new),
            ..SessionMeta::default()
        };
        s
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn attention_inbox_sorting_and_tie_breakers() {
        let running = ProcessState::Running { pid: 100 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 900,
        };

        let sessions = vec![
            make_session(
                "s-exited",
                Some("done-old"),
                exited,
                AgentState::Blocked,
                999,
                999,
            ),
            make_session(
                "s-idle",
                Some("idle"),
                running.clone(),
                AgentState::Idle,
                500,
                100,
            ),
            make_session(
                "s-done",
                Some("done"),
                running.clone(),
                AgentState::Done,
                500,
                100,
            ),
            make_session(
                "s-work",
                Some("work"),
                running.clone(),
                AgentState::Working,
                500,
                100,
            ),
            make_session(
                "s-err",
                Some("err"),
                running.clone(),
                AgentState::Error,
                500,
                100,
            ),
            make_session(
                "s-blk-b",
                Some("blk-b"),
                running.clone(),
                AgentState::Blocked,
                200,
                100,
            ),
            make_session(
                "s-blk-a",
                Some("blk-a"),
                running.clone(),
                AgentState::Blocked,
                200,
                100,
            ),
            make_session(
                "s-blk-newer-created",
                Some("blk-c"),
                running.clone(),
                AgentState::Blocked,
                200,
                150,
            ),
            make_session(
                "s-blk-latest-upd",
                Some("blk-top"),
                running,
                AgentState::Blocked,
                300,
                50,
            ),
        ];

        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(sessions);

        let ordered_ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ordered_ids,
            vec![
                "s-blk-latest-upd",
                "s-blk-newer-created",
                "s-blk-a",
                "s-blk-b",
                "s-err",
                "s-work",
                "s-done",
                "s-idle",
                "s-exited",
            ]
        );
        assert_eq!(
            state.selected_id().map(SessionId::as_str),
            Some("s-blk-latest-upd")
        );

        let counts = state.attention_counts();
        assert_eq!(
            counts,
            AttentionCounts {
                blocked: 4,
                error: 1,
                working: 1,
                done: 1,
                idle: 1,
                exited: 1,
                total: 9,
            }
        );
    }

    #[test]
    fn team_tree_groups_prioritizes_needs_you_teams_lead_workers_nesting_and_solo() {
        let mut state = DashboardState::new("/tmp/tree.sock");
        state.set_sessions(vec![
            // Alpha team: all working (no Needs You)
            make_team_session(
                "a-lead",
                "alpha-lead",
                AgentKind::Claude,
                "team-a",
                "Alpha",
                TeamRole::Lead,
                None,
                AgentState::Working,
            ),
            make_team_session(
                "a-w1",
                "alpha-w1",
                AgentKind::Codex,
                "team-a",
                "Alpha",
                TeamRole::Worker,
                Some("a-lead"),
                AgentState::Working,
            ),
            // Zeta team: has a Blocked worker -> must sort BEFORE Alpha!
            make_team_session(
                "z-w2",
                "zeta-sub",
                AgentKind::Gemini,
                "team-z",
                "Zeta",
                TeamRole::Worker,
                Some("z-w1"),
                AgentState::Working,
            ),
            make_team_session(
                "z-w1",
                "zeta-w1",
                AgentKind::Codex,
                "team-z",
                "Zeta",
                TeamRole::Worker,
                Some("z-lead"),
                AgentState::Blocked,
            ),
            make_team_session(
                "z-lead",
                "zeta-lead",
                AgentKind::Agy,
                "team-z",
                "Zeta",
                TeamRole::Lead,
                None,
                AgentState::Working,
            ),
            // Solo session
            make_session(
                "solo-1",
                Some("solo-shell"),
                ProcessState::Running { pid: 55 },
                AgentState::Idle,
                100,
                100,
            ),
        ]);

        let rows = state.tree_rows();
        assert_eq!(rows.len(), 9);
        assert!(matches!(
            &rows[0],
            TreeRow::TeamHeader {
                team_name,
                needs_you_count: 1,
                total_count: 3,
                ..
            } if team_name == "Zeta"
        ));
        assert_eq!(
            rows[1],
            TreeRow::Session {
                session_id: SessionId::new("z-lead"),
                depth: 0,
                is_lead: true,
                tree_prefix: String::new(),
            }
        );
        assert_eq!(
            rows[2],
            TreeRow::Session {
                session_id: SessionId::new("z-w1"),
                depth: 1,
                is_lead: false,
                tree_prefix: "└─ ".to_owned(),
            }
        );
        assert_eq!(
            rows[3],
            TreeRow::Session {
                session_id: SessionId::new("z-w2"),
                depth: 2,
                is_lead: false,
                tree_prefix: "   └─ ".to_owned(),
            }
        );
        assert!(matches!(
            &rows[4],
            TreeRow::TeamHeader {
                team_name,
                needs_you_count: 0,
                total_count: 2,
                ..
            } if team_name == "Alpha"
        ));
        assert_eq!(rows[5].session_id(), Some(&SessionId::new("a-lead")));
        assert_eq!(rows[6].session_id(), Some(&SessionId::new("a-w1")));
        assert!(matches!(
            &rows[7],
            TreeRow::SoloHeader { total_count: 1, .. }
        ));
        assert_eq!(rows[8].session_id(), Some(&SessionId::new("solo-1")));

        // Initial selection lands on first selectable session (z-lead), skipping Zeta header.
        assert_eq!(state.selected_id(), Some(&SessionId::new("z-lead")));
        assert_eq!(state.selected_tree_row_index(), Some(1));

        // j / k navigation skips every TeamHeader and SoloHeader cleanly.
        let mut visited = vec![state.selected_id().unwrap().as_str().to_owned()];
        for _ in 0..5 {
            state.handle_key_event(key(KeyCode::Char('j')));
            visited.push(state.selected_id().unwrap().as_str().to_owned());
        }
        assert_eq!(
            visited,
            vec!["z-lead", "z-w1", "z-w2", "a-lead", "a-w1", "solo-1"]
        );

        // Numeric shortcuts 1..9 jump directly to the Nth selectable session.
        state.handle_key_event(key(KeyCode::Char('4')));
        assert_eq!(state.selected_id(), Some(&SessionId::new("a-lead")));
        state.handle_key_event(key(KeyCode::Char('6')));
        assert_eq!(state.selected_id(), Some(&SessionId::new("solo-1")));
        // Tab wraps back around to the first session.
        state.handle_key_event(key(KeyCode::Tab));
        assert_eq!(state.selected_id(), Some(&SessionId::new("z-lead")));
    }

    #[test]
    fn selection_stays_stable_across_resorts_and_handles_daemon_events() {
        let running = ProcessState::Running { pid: 10 };
        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![
            make_session(
                "s-1",
                Some("alpha"),
                running.clone(),
                AgentState::Working,
                100,
                100,
            ),
            make_session(
                "s-2",
                Some("beta"),
                running.clone(),
                AgentState::Idle,
                50,
                50,
            ),
        ]);

        state.select_next();
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        state.set_preview(SessionId::new("s-2"), "hello\n".into(), 1, false);

        state.apply_event(&DaemonEvent::SessionStatusChanged {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
            previous: AgentStatus::default(),
            current: AgentStatus {
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve?".into()),
                updated_at_ms: 200,
                attention: None,
            },
            timestamp_ms: 200,
        });
        assert_eq!(state.sessions()[0].id.as_str(), "s-2");
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        assert_eq!(state.selected_index(), Some(0));
        assert_eq!(state.preview_content(), "hello\n");

        state.apply_event(&DaemonEvent::SessionSpawned {
            session: make_session("s-3", Some("gamma"), running, AgentState::Error, 250, 250),
            timestamp_ms: 250,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-2", "s-3", "s-1"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));

        state.apply_event(&DaemonEvent::SessionExited {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 300,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-3", "s-1", "s-2"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        assert!(
            state
                .selected_session()
                .expect("selected")
                .process
                .is_exited()
        );

        state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
            timestamp_ms: 350,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-3", "s-1"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-3"));
        assert!(state.preview_content().is_empty());
    }

    #[test]
    fn keyboard_navigation_actions_and_guards() {
        let running = ProcessState::Running { pid: 42 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 200,
        };

        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![
            make_session(
                "s-run",
                Some("live"),
                running,
                AgentState::Blocked,
                100,
                100,
            ),
            make_session("s-dead", Some("dead"), exited, AgentState::Done, 100, 100),
        ]);

        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::Attach(SessionId::new("s-run"))
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('a'))),
            Action::Attach(SessionId::new("s-run"))
        );
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT)),
            Action::KillSession(SessionId::new("s-run"))
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('d'))),
            Action::None
        );
        assert!(
            state
                .banner()
                .expect("banner on remove running")
                .contains("Shift+K")
        );

        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('j'))),
            Action::None
        );
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-dead"));
        assert_eq!(state.handle_key_event(key(KeyCode::Down)), Action::None);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-dead"));

        assert_eq!(state.handle_key_event(key(KeyCode::Enter)), Action::None);
        assert!(
            state
                .banner()
                .expect("exited attach banner")
                .contains("exited")
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('s'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Normal);
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT)),
            Action::None
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('d'))),
            Action::RemoveSession {
                target: SessionId::new("s-dead"),
                force: false,
            }
        );

        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('k'))),
            Action::None
        );
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-run"));
        assert_eq!(state.handle_key_event(key(KeyCode::Up)), Action::None);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-run"));

        // Inspector toggle ('i'), Refresh ('R'), Help ('?'), Quit ('q' / Ctrl-C).
        assert!(!state.inspector_open());
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('i'))),
            Action::None
        );
        assert!(state.inspector_open());
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('i'))),
            Action::None
        );
        assert!(!state.inspector_open());

        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT)),
            Action::Refresh
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('?'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Help);
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('?'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Normal);
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('q'))),
            Action::Quit
        );
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn quick_reply_supports_needs_you_targeting_choice_shortcuts_free_text_and_cancel() {
        let running = ProcessState::Running { pid: 42 };
        let mut s_work = make_session(
            "s-work",
            Some("builder"),
            running.clone(),
            AgentState::Working,
            200,
            100,
        );
        s_work.meta.team_id = Some("t-1".into());
        s_work.meta.team_name = Some("Core".into());
        s_work.meta.role = TeamRole::Lead;

        let mut s_blk = make_session(
            "s-blk",
            Some("approver"),
            running,
            AgentState::Blocked,
            150,
            100,
        );
        s_blk.meta.team_id = Some("t-1".into());
        s_blk.meta.team_name = Some("Core".into());
        s_blk.meta.role = TeamRole::Worker;
        s_blk.status.attention = Some(AttentionInfo {
            reason: Some("Allow rm -rf?".into()),
            choices: vec!["y".into(), "n".into()],
            since_ms: 100,
            inferred: false,
        });

        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![s_work, s_blk]);
        // Selected is s-work (Team Lead is row 1). Pressing 'r' must target the Needs You worker!
        assert_eq!(state.selected_id(), Some(&SessionId::new("s-work")));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('r'))),
            Action::None
        );
        assert_eq!(
            state.mode(),
            &InputMode::QuickReply {
                target: SessionId::new("s-blk"),
                buffer: String::new(),
                choices: vec!["y".into(), "n".into()],
            }
        );

        // Pressing '2' immediately picks choice #2 ("n") and dispatches Action::QuickReply.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('2'))),
            Action::QuickReply {
                target: SessionId::new("s-blk"),
                text: "n".into(),
            }
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Free-text edit + backspace + Enter dispatches Action::QuickReply.
        state.handle_key_event(key(KeyCode::Char('r')));
        for ch in ['y', 'e', 's', 'x'] {
            assert_eq!(state.handle_key_event(key(KeyCode::Char(ch))), Action::None);
        }
        state.handle_key_event(key(KeyCode::Backspace));
        // Digits appended after non-empty buffer stay literal text instead of triggering choice.
        state.handle_key_event(key(KeyCode::Char('1')));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::QuickReply {
                target: SessionId::new("s-blk"),
                text: "yes1".into(),
            }
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Esc cancels cleanly.
        state.handle_key_event(key(KeyCode::Char('r')));
        state.handle_key_event(key(KeyCode::Char('a')));
        assert_eq!(state.handle_key_event(key(KeyCode::Esc)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);

        // Empty submit cancels cleanly with banner.
        state.handle_key_event(key(KeyCode::Char('r')));
        assert_eq!(state.handle_key_event(key(KeyCode::Enter)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);
        assert!(
            state
                .banner()
                .expect("empty reply banner")
                .contains("empty")
        );
    }

    #[test]
    fn history_overlay_filtering_tabs_navigation_and_revive_actions() {
        let mut state = DashboardState::new("/tmp/hist.sock");
        let rec_claude = SessionRecord {
            schema_version: SESSION_RECORD_SCHEMA_VERSION,
            id: SessionId::new("s-hist-claude"),
            address: None,
            name: Some("auth-refactor".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["claude".into()],
            cwd: "/repo/auth".into(),
            daemon_pid: None,
            created_at_ms: 2000,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 2500,
            },
            status: AgentStatus::default(),
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                agent_session_hash: Some("hash-claude-1".into()),
                ..SessionMeta::default()
            },
            last_resume_command: Some(vec![
                "claude".into(),
                "--resume".into(),
                "hash-claude-1".into(),
            ]),
            removed_at_ms: None,
            auto_title: None,
            events: Vec::new(),
            dropped_events: 0,
        };
        let rec_codex = SessionRecord {
            schema_version: SESSION_RECORD_SCHEMA_VERSION,
            id: SessionId::new("s-hist-codex"),
            address: None,
            name: Some("test-runner".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["codex".into()],
            cwd: "/repo/tests".into(),
            daemon_pid: None,
            created_at_ms: 1000,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 1500,
            },
            status: AgentStatus::default(),
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Codex),
                ..SessionMeta::default()
            },
            last_resume_command: None,
            removed_at_ms: None,
            auto_title: None,
            events: Vec::new(),
            dropped_events: 0,
        };
        let team_rec = TeamRecord {
            schema_version: 1,
            team_id: "team-alpha-1".into(),
            name: "Alpha Squad".into(),
            lead_session_id: Some(SessionId::new("s-hist-claude")),
            member_session_ids: vec![
                SessionId::new("s-hist-claude"),
                SessionId::new("s-hist-codex"),
            ],
            cwd: "/repo".into(),
            created_at_ms: 2000,
            archived_at_ms: None,
            notes: Some("Release prep".into()),
        };

        // Open History overlay with 'H' -> returns Action::LoadHistory.
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT)),
            Action::LoadHistory
        );
        state.set_history_data(vec![rec_claude, rec_codex], vec![team_rec]);

        // Navigate down with 'j' to select second session, then Enter revives it.
        state.handle_key_event(key(KeyCode::Char('j')));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::ReviveSession(SessionId::new("s-hist-codex"))
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Re-open History, type live filter "claude" -> filters down to 1 session -> Enter revives.
        state.handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        for ch in "claude".chars() {
            state.handle_key_event(key(KeyCode::Char(ch)));
        }
        assert_eq!(state.filtered_history_sessions("claude").len(), 1);
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::ReviveSession(SessionId::new("s-hist-claude"))
        );

        // Re-open History, Tab to Teams tab -> Enter revives team!
        state.handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        state.handle_key_event(key(KeyCode::Tab));
        assert!(matches!(
            state.mode(),
            InputMode::History(HistoryOverlayState {
                tab: HistoryTab::Teams,
                ..
            })
        ));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::ReviveTeam("team-alpha-1".into())
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Esc closes cleanly.
        state.handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        assert_eq!(state.handle_key_event(key(KeyCode::Esc)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);
    }

    #[test]
    fn inspector_helpers_synthesize_resume_command_git_summary_and_timeline() {
        let state = DashboardState::new("/tmp/insp.sock");
        let mut session = make_team_session(
            "s-1",
            "lead",
            AgentKind::Claude,
            "t-1",
            "Build",
            TeamRole::Lead,
            None,
            AgentState::Working,
        );
        let badge = state.agent_badge_for(&session);
        assert_eq!(badge.icon_glyph, "✦");
        assert_eq!(badge.accent_hex, "#D97757");

        // Without hash -> fallback command.
        let (cmd, used_hash) = state.resume_command_for(&session);
        assert_eq!(cmd, vec!["claude"]);
        assert!(!used_hash);

        // With hash -> native resume command.
        session.meta.agent_session_hash = Some("550e8400-e29b-41d4-a716-446655440000".into());
        let (cmd, used_hash) = state.resume_command_for(&session);
        assert_eq!(
            cmd,
            vec!["claude", "--resume", "550e8400-e29b-41d4-a716-446655440000"]
        );
        assert!(used_hash);

        // GitSummary formatting.
        assert_eq!(
            GitSummary {
                branch: Some("main".into()),
                dirty_count: 0,
                is_repo: true,
            }
            .display_label(),
            "main (clean)"
        );
        assert_eq!(
            GitSummary {
                branch: Some("feat/f19".into()),
                dirty_count: 3,
                is_repo: true,
            }
            .display_label(),
            "feat/f19 (3 dirty)"
        );
        assert_eq!(
            GitSummary {
                branch: None,
                dirty_count: 0,
                is_repo: false,
            }
            .display_label(),
            "not a git repo"
        );

        // Wait duration formatting.
        assert_eq!(format_wait_duration(12_000), "12s");
        assert_eq!(format_wait_duration(125_000), "2m 5s");
        assert_eq!(format_wait_duration(3_780_000), "1h 3m");

        // Audit timeline extraction.
        let mut record = SessionRecord::from_spawn(&session, 100);
        record = record.apply(&DaemonEvent::SessionStatusChanged {
            session_id: session.id.clone(),
            name: session.name.clone(),
            previous: AgentStatus::default(),
            current: AgentStatus {
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve push?".into()),
                updated_at_ms: 200,
                attention: None,
            },
            timestamp_ms: 200,
        });
        let timeline = timeline_from_record(&record, 5);
        assert_eq!(timeline.len(), 2);
        assert_eq!(timeline[0].label, "spawned");
        assert_eq!(timeline[1].label, "idle -> blocked (claude)");
        assert_eq!(timeline[1].detail.as_deref(), Some("Approve push?"));
    }

    #[test]
    fn new_session_modal_tab_edit_submit_and_cancel() {
        let mut state = DashboardState::new("/tmp/test.sock");

        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('n'))),
            Action::None
        );
        assert_eq!(
            state.mode(),
            &InputMode::NewSession {
                name: String::new(),
                command: String::new(),
                focus_command: false,
            }
        );

        for ch in "worker-1x".chars() {
            state.handle_key_event(key(KeyCode::Char(ch)));
        }
        state.handle_key_event(key(KeyCode::Backspace));

        state.handle_key_event(key(KeyCode::Tab));
        for ch in "/bin/sh -c 'echo hi'".chars() {
            state.handle_key_event(key(KeyCode::Char(ch)));
        }

        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::SpawnSession {
                name: Some("worker-1".into()),
                command: vec!["/bin/sh".into(), "-c".into(), "echo hi".into()],
            }
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        state.handle_key_event(key(KeyCode::Char('n')));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::SpawnSession {
                name: None,
                command: Vec::new(),
            }
        );

        state.handle_key_event(key(KeyCode::Char('n')));
        state.handle_key_event(key(KeyCode::Char('x')));
        assert_eq!(state.handle_key_event(key(KeyCode::Esc)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);
    }

    #[test]
    fn parse_command_line_handles_quotes_and_spaces() {
        assert!(parse_command_line("   ").is_empty());
        assert_eq!(
            parse_command_line("claude --print"),
            vec!["claude", "--print"]
        );
        assert_eq!(
            parse_command_line("sh -c \"hello world\" 'a b'"),
            vec!["sh", "-c", "hello world", "a b"]
        );
    }

    #[test]
    fn team_tree_handles_multi_branch_prefixes_cycles_and_custom_registry_overrides() {
        let mut reg = AgentRegistry::builtin();
        reg.apply_overrides(vec![wells_core::AgentAdapterOverride {
            kind: AgentKind::Claude,
            display_name: Some("Claude Custom".into()),
            cli_binary: None,
            icon_glyph: Some("★".into()),
            icon_key: None,
            accent_hex: Some("#FF00AA".into()),
            resume_args: None,
            detect_binaries: None,
        }]);
        let mut state = DashboardState::with_registry("/tmp/custom.sock", reg);

        // Multi-sibling workers + nested sub-worker + cyclic pair (never dropped or infinite loop).
        let lead = make_team_session(
            "lead",
            "lead",
            AgentKind::Claude,
            "t-multi",
            "Multi",
            TeamRole::Lead,
            None,
            AgentState::Working,
        );
        let mut w1 = make_team_session(
            "w1",
            "worker-1",
            AgentKind::Codex,
            "t-multi",
            "Multi",
            TeamRole::Worker,
            Some("lead"),
            AgentState::Blocked,
        );
        w1.status.updated_at_ms = 900;
        let mut w1_child = make_team_session(
            "w1a",
            "sub-1a",
            AgentKind::Gemini,
            "t-multi",
            "Multi",
            TeamRole::Worker,
            Some("w1"),
            AgentState::Working,
        );
        w1_child.status.updated_at_ms = 800;
        let mut w2 = make_team_session(
            "w2",
            "worker-2",
            AgentKind::Shell,
            "t-multi",
            "Multi",
            TeamRole::Worker,
            Some("lead"),
            AgentState::Idle,
        );
        w2.status.updated_at_ms = 700;

        // Cyclic pair in a second team.
        let c1 = make_team_session(
            "c1",
            "cyc-1",
            AgentKind::Claude,
            "t-cyc",
            "ZetaCycle",
            TeamRole::Worker,
            Some("c2"),
            AgentState::Working,
        );
        let c2 = make_team_session(
            "c2",
            "cyc-2",
            AgentKind::Codex,
            "t-cyc",
            "ZetaCycle",
            TeamRole::Worker,
            Some("c1"),
            AgentState::Working,
        );

        let badge = state.agent_badge_for(&lead);
        assert_eq!(badge.icon_glyph, "★");
        assert_eq!(badge.accent_hex, "#FF00AA");
        assert_eq!(badge.display_name, "Claude Custom");

        state.set_sessions(vec![lead, w1, w1_child, w2, c1, c2]);
        let rows = state.tree_rows();

        // Multi team has Needs You worker -> comes first with exact box-drawing connectors.
        assert_eq!(
            rows[2],
            TreeRow::Session {
                session_id: SessionId::new("w1"),
                depth: 1,
                is_lead: false,
                tree_prefix: "├─ ".to_owned(),
            }
        );
        assert_eq!(
            rows[3],
            TreeRow::Session {
                session_id: SessionId::new("w1a"),
                depth: 2,
                is_lead: false,
                tree_prefix: "│  └─ ".to_owned(),
            }
        );
        assert_eq!(
            rows[4],
            TreeRow::Session {
                session_id: SessionId::new("w2"),
                depth: 1,
                is_lead: false,
                tree_prefix: "└─ ".to_owned(),
            }
        );

        // Cyclic team members must both be emitted without hanging or dropping either.
        let selectable: Vec<&str> = state
            .selectable_session_ids()
            .into_iter()
            .map(SessionId::as_str)
            .collect();
        assert_eq!(selectable.len(), 6);
        assert!(selectable.contains(&"c1"));
        assert!(selectable.contains(&"c2"));
    }
}

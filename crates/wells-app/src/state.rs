//! Pure headless UI state, Team Hierarchy, Needs You, Inspector, and History ViewModels for `wells-app`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use wells_core::session_title::record_title;
use wells_core::{AgentRegistry, AuditEntry, AuditKind, SessionRecord, TeamRecord};
use wells_protocol::{
    AgentKind, AgentState, DaemonEvent, ProcessState, SessionId, SessionInfo, TeamRole,
};

use crate::attention::{AttentionAlert, AttentionTracker};
use crate::layout::{PaneId, SessionFilter, SpaceId, WorkspaceLayout};
use crate::remote::{MachineScope, RemoteSessions, SessionKey};

/// Default fallback brand accent RGB when a custom adapter specifies no/invalid hex color.
pub const DEFAULT_AGENT_ACCENT_RGB: u32 = 0x64748B;

/// Resolved brand icon, badge label, and accent color for a coding agent or shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentVisual {
    /// Canonical agent kind.
    pub kind: AgentKind,
    /// Human-friendly display name (e.g., `"Claude Code"`).
    pub display_name: String,
    /// Single-cell Unicode/Nerd glyph from [`AgentRegistry`].
    pub icon_glyph: String,
    /// Stable icon asset key (e.g., `"claude"`, `"agy"`).
    pub icon_key: String,
    /// Compact 2-3 char uppercase code for crisp GPUI badges (e.g., `"CLD"`, `"AGY"`).
    pub short_code: String,
    /// Brand accent color as `#RRGGBB`.
    pub accent_hex: String,
    /// Parsed 24-bit RGB accent color for GPUI `rgb(...)`.
    pub accent_rgb: u32,
}

/// Parses a `#RRGGBB` or `RRGGBB` hex color string into a `0xRRGGBB` `u32`.
pub fn parse_hex_rgb(hex: &str) -> Option<u32> {
    let trimmed = hex.trim();
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(raw, 16).ok()
}

/// Returns a crisp 2-3 character badge code for `kind`.
pub fn agent_short_code(kind: &AgentKind) -> String {
    match kind {
        AgentKind::Agy => "AGY".to_owned(),
        AgentKind::Claude => "CLD".to_owned(),
        AgentKind::Codex => "CDX".to_owned(),
        AgentKind::Grok => "GRK".to_owned(),
        AgentKind::Gemini => "GEM".to_owned(),
        AgentKind::Cursor => "CUR".to_owned(),
        AgentKind::Opencode => "OPC".to_owned(),
        AgentKind::Shell => "SH".to_owned(),
        AgentKind::Custom(name) => {
            let clean: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(3)
                .collect::<String>()
                .to_ascii_uppercase();
            if clean.is_empty() {
                "AGT".to_owned()
            } else {
                clean
            }
        }
    }
}

/// Resolves brand icon glyph, icon key, display name, and accent RGB using [`AgentRegistry`].
pub fn resolve_agent_visual(
    registry: &AgentRegistry,
    kind: Option<&AgentKind>,
    command: &[String],
) -> AgentVisual {
    let effective_kind = kind
        .cloned()
        .unwrap_or_else(|| registry.detect_from_command(command));
    let short_code = agent_short_code(&effective_kind);

    if let Some(adapter) = registry.get(&effective_kind) {
        let accent_rgb = parse_hex_rgb(&adapter.accent_hex).unwrap_or(DEFAULT_AGENT_ACCENT_RGB);
        return AgentVisual {
            kind: effective_kind,
            display_name: adapter.display_name.clone(),
            icon_glyph: adapter.icon_glyph.clone(),
            icon_key: adapter.icon_key.clone(),
            short_code,
            accent_hex: adapter.accent_hex.clone(),
            accent_rgb,
        };
    }

    let name = effective_kind.as_str().to_owned();
    AgentVisual {
        kind: effective_kind,
        display_name: name.clone(),
        icon_glyph: "●".to_owned(),
        icon_key: name,
        short_code,
        accent_hex: "#64748B".to_owned(),
        accent_rgb: DEFAULT_AGENT_ACCENT_RGB,
    }
}

/// Aggregated Attention Inbox counts across all known sessions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AttentionCounts {
    /// Running sessions in [`AgentState::Blocked`] (`Needs You`).
    pub blocked: usize,
    /// Running sessions in [`AgentState::Error`].
    pub error: usize,
    /// Running sessions in [`AgentState::Working`].
    pub working: usize,
    /// Running sessions in [`AgentState::Done`].
    pub done: usize,
    /// Running sessions in [`AgentState::Idle`].
    pub idle: usize,
    /// Exited sessions.
    pub exited: usize,
    /// Total tracked sessions.
    pub total: usize,
}

impl AttentionCounts {
    /// Total running sessions needing immediate user attention (`blocked + error`).
    pub const fn needs_attention(&self) -> usize {
        self.blocked + self.error
    }
}

/// Per-Space status rollup derived from live sessions bound inside each Space's tabs/panes.
///
/// Spaces are orthogonal to Teams: this rollup aggregates sessions attached inside each Space
/// without conflating Team membership with Space membership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceSummary {
    /// Stable Space identifier.
    pub id: SpaceId,
    /// Human-readable Space name.
    pub name: String,
    /// Optional remote machine alias (`None` = local).
    pub machine: Option<String>,
    /// Optional default working directory for this Space.
    pub default_cwd: Option<String>,
    /// Number of workspace tabs inside this Space.
    pub tab_count: usize,
    /// Total number of panes across all tabs in this Space.
    pub pane_count: usize,
    /// Count of distinct running `Blocked` (`Needs You`) sessions bound in this Space.
    pub needs_you_count: usize,
    /// Count of distinct running `Working` sessions bound in this Space.
    pub working_count: usize,
    /// Count of distinct unread sessions (`NeedsReply` or `BackgroundDone`) associated with this Space.
    pub unread_count: usize,
    /// Count of distinct unread background-completed sessions associated with this Space.
    pub unread_done_count: usize,
    /// `true` when this Space is currently active.
    pub active: bool,
}

/// Top Team Tab descriptor derived from live sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamTabItem {
    /// `None` represents the global `All` tab; `Some(team_id)` filters to a specific team.
    pub team_id: Option<String>,
    /// Human-readable tab label (`"All"` or team name).
    pub label: String,
    /// Total sessions belonging to this tab.
    pub total_count: usize,
    /// Running sessions belonging to this tab.
    pub running_count: usize,
    /// Running sessions in `Blocked` (`Needs You`) state belonging to this tab.
    pub needs_you_count: usize,
}

/// Single member row inside a [`SidebarSection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarMemberRow {
    /// Session ID referencing [`AppState::sessions`].
    pub session_id: String,
    /// Tree indentation depth (`0` = Lead or Solo, `1` = direct Worker, `2+` = nested sub-worker).
    pub depth: usize,
    /// `true` when this member is the Team Lead.
    pub is_lead: bool,
    /// `true` when this member is a team worker.
    pub is_worker: bool,
}

/// Grouped sidebar section representing either a Team hierarchy or `Solo Sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarSection {
    /// `Some(team_id)` for a Team section, or `None` for the `Solo` section.
    pub team_id: Option<String>,
    /// Section header title (team name or `"Solo"`).
    pub title: String,
    /// Number of running `Blocked` (`Needs You`) sessions in this section.
    pub needs_you_count: usize,
    /// Number of running sessions in this section.
    pub running_count: usize,
    /// Ordered member rows (`LEAD` first, then indented workers).
    pub rows: Vec<SidebarMemberRow>,
}

/// Prioritized `Needs You` item rendered in the top Needs You Banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouItem {
    /// Target session ID.
    pub session_id: String,
    /// Human-readable session name or short ID.
    pub display_name: String,
    /// Optional team ID.
    pub team_id: Option<String>,
    /// Optional team display name.
    pub team_name: Option<String>,
    /// Resolved agent icon & accent color.
    pub agent: AgentVisual,
    /// Human-readable reason / prompt message.
    pub reason: String,
    /// `true` when attention was inferred by the daemon stuck detector.
    pub inferred: bool,
    /// Epoch ms timestamp when attention was first requested.
    pub since_ms: u64,
    /// Suggested one-click quick-reply choices (e.g., `["y", "n"]`).
    pub choices: Vec<String>,
}

/// Cached git repository summary loaded asynchronously off the UI thread for the Inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSummary {
    /// Current branch name (or detached HEAD short SHA), if available.
    pub branch: Option<String>,
    /// Count of modified/untracked files from `git status --short`.
    pub dirty_count: usize,
    /// Trimmed `git status --short` output (may be empty when clean).
    pub short_status: String,
    /// `true` when `cwd` is inside a git repository.
    pub is_git_repo: bool,
}

/// Human-readable audit trail entry shown in the Inspector timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    /// UNIX epoch timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// Short transition label (e.g., `"working -> blocked"` or `"spawned"`).
    pub label: String,
    /// Optional detail text (e.g., status message or exit code).
    pub detail: Option<String>,
}

impl TimelineEntry {
    /// Converts a persisted [`AuditEntry`] into a concise UI timeline entry.
    pub fn from_audit(entry: &AuditEntry) -> Self {
        match &entry.kind {
            AuditKind::Spawned { pid } => Self {
                timestamp_ms: entry.timestamp_ms,
                label: "spawned".to_owned(),
                detail: pid.map(|p| format!("pid {p}")),
            },
            AuditKind::StatusChanged {
                from, to, message, ..
            } => Self {
                timestamp_ms: entry.timestamp_ms,
                label: format!("{} -> {}", from.as_str(), to.as_str()),
                detail: message.clone(),
            },
            AuditKind::MetaUpdated { meta } => {
                let mut parts = Vec::new();
                if let Some(ref kind) = meta.agent_kind {
                    parts.push(format!("agent={kind}"));
                }
                if !meta.role.is_solo() {
                    parts.push(format!("role={}", meta.role));
                }
                if meta.agent_session_hash.is_some() {
                    parts.push("hash bound".to_owned());
                }
                Self {
                    timestamp_ms: entry.timestamp_ms,
                    label: "meta updated".to_owned(),
                    detail: (!parts.is_empty()).then(|| parts.join(" · ")),
                }
            }
            AuditKind::Exited { exit_code, signal } => {
                let detail = match (exit_code, signal) {
                    (Some(code), _) => Some(format!("exit {code}")),
                    (None, Some(sig)) => Some(format!("signal {sig}")),
                    (None, None) => None,
                };
                Self {
                    timestamp_ms: entry.timestamp_ms,
                    label: "exited".to_owned(),
                    detail,
                }
            }
            AuditKind::Removed => Self {
                timestamp_ms: entry.timestamp_ms,
                label: "removed".to_owned(),
                detail: None,
            },
            AuditKind::Lost { reason } => Self {
                timestamp_ms: entry.timestamp_ms,
                label: "lost".to_owned(),
                detail: Some(reason.clone()),
            },
        }
    }
}

/// Off-UI-thread cached inspector payload returned by `AppBackend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorData {
    /// Session ID this cached data belongs to.
    pub session_id: String,
    /// Optional git branch & dirty summary for the session's `cwd` / `worktree_path`.
    pub git: Option<GitSummary>,
    /// Chronological audit timeline loaded from `SessionStore` (newest last).
    pub timeline: Vec<TimelineEntry>,
    /// Persisted `agent_session_hash` fallback if live metadata hasn't synced yet.
    pub persisted_hash: Option<String>,
}

/// Complete ViewModel for the right-side dockable Agent Inspector Panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorViewModel {
    /// Selected session ID.
    pub session_id: String,
    /// Session display name (or short ID).
    pub display_name: String,
    /// Resolved agent icon, display name, and accent color.
    pub agent: AgentVisual,
    /// Team role (`solo`, `lead`, `worker`).
    pub role: TeamRole,
    /// Optional team ID.
    pub team_id: Option<String>,
    /// Optional team display name.
    pub team_name: Option<String>,
    /// Optional parent session ID.
    pub parent_session_id: Option<String>,
    /// Vendor-native session/conversation hash, if bound.
    pub agent_session_hash: Option<String>,
    /// Synthesized native resume command (or command re-run fallback) formatted for display & copy.
    pub resume_command: String,
    /// `true` when `resume_command` uses the vendor's native `--resume <hash>` template.
    pub has_native_resume: bool,
    /// Working directory.
    pub cwd: String,
    /// Optional isolated git worktree path.
    pub worktree_path: Option<String>,
    /// Optional assigned task summary.
    pub task_summary: Option<String>,
    /// `true` when the underlying process is currently running.
    pub process_running: bool,
    /// Current semantic agent state.
    pub state: AgentState,
    /// Cached git branch & dirty summary, when loaded.
    pub git: Option<GitSummary>,
    /// Cached audit status timeline, when loaded.
    pub timeline: Vec<TimelineEntry>,
    /// `true` when this session belongs to a team and is not already Team Lead.
    pub can_promote_lead: bool,
    /// Warning shown when the session's first message (task) was not delivered.
    pub first_message_warning: Option<String>,
}

/// Active tab inside the Agent History & Team Revive drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryTab {
    /// Wells sessions merged with imported provider history (F59).
    #[default]
    All,
    /// Individual historical sessions from `SessionStore`.
    Sessions,
    /// Persisted cross-agent teams from `TeamStore`.
    Teams,
}

impl HistoryTab {
    /// Ordered list of drawer tabs.
    pub const ALL: [Self; 3] = [Self::All, Self::Sessions, Self::Teams];

    /// Short human-readable tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Sessions => "Sessions",
            Self::Teams => "Teams",
        }
    }

    /// The tab after this one, wrapping around.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Sessions,
            Self::Sessions => Self::Teams,
            Self::Teams => Self::All,
        }
    }
}

/// State and deterministic search filters for the Agent History & Team Revive drawer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HistoryDrawerState {
    /// Whether the History & Revive drawer overlay is visible.
    pub open: bool,
    /// Active drawer tab (`Sessions` or `Teams`).
    pub tab: HistoryTab,
    /// Free-text search filter query.
    pub query: String,
    /// Whether keyboard input is currently captured by the drawer's search box.
    pub search_focused: bool,
    /// Cached historical session records sorted newest-first.
    pub sessions: Vec<SessionRecord>,
    /// Cached historical team records sorted newest-first.
    pub teams: Vec<TeamRecord>,
    /// `true` while an asynchronous `RefreshHistory` load is in flight.
    pub loading: bool,
}

impl HistoryDrawerState {
    /// Opens the drawer and focuses the search bar.
    pub fn open_drawer(&mut self) {
        self.open = true;
        self.search_focused = true;
    }

    /// Closes the drawer and releases search focus.
    pub fn close(&mut self) {
        self.open = false;
        self.search_focused = false;
    }

    /// Appends text to the search query.
    pub fn push_str(&mut self, text: &str) {
        self.query.push_str(text);
    }

    /// Removes the last character from the search query.
    pub fn backspace(&mut self) {
        self.query.pop();
    }

    /// Clears the current search query.
    pub fn clear_query(&mut self) {
        self.query.clear();
    }

    /// Replaces cached history records with fresh off-thread results, sorted newest-first.
    pub fn apply_loaded(&mut self, mut sessions: Vec<SessionRecord>, mut teams: Vec<TeamRecord>) {
        sessions.sort_by(|a, b| (b.created_at_ms, &b.id).cmp(&(a.created_at_ms, &a.id)));
        teams.sort_by(|a, b| (b.created_at_ms, &b.team_id).cmp(&(a.created_at_ms, &a.team_id)));
        self.sessions = sessions;
        self.teams = teams;
        self.loading = false;
    }

    /// Returns historical sessions matching `self.query` in newest-first order.
    pub fn filtered_sessions<'a>(&'a self, registry: &AgentRegistry) -> Vec<&'a SessionRecord> {
        self.titled_sessions(registry, |_| None)
            .into_iter()
            .map(|(rec, _)| rec)
            .collect()
    }

    /// Returns matching historical sessions with their display titles, newest first.
    /// `imported` supplies an opt-in provider transcript title for a record.
    pub fn titled_sessions<'a>(
        &'a self,
        registry: &AgentRegistry,
        imported: impl Fn(&SessionRecord) -> Option<String>,
    ) -> Vec<(&'a SessionRecord, String)> {
        let needle = self.query.trim().to_ascii_lowercase();
        self.sessions
            .iter()
            .map(|rec| {
                let title = record_title(rec, registry, imported(rec).as_deref());
                (rec, title)
            })
            .filter(|(rec, title)| {
                needle.is_empty()
                    || title.to_ascii_lowercase().contains(&needle)
                    || record_matches(rec, registry, &needle)
            })
            .collect()
    }

    /// Returns historical teams matching `self.query` in newest-first order.
    pub fn filtered_teams(&self) -> Vec<&TeamRecord> {
        let needle = self.query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.teams.iter().collect();
        }
        self.teams
            .iter()
            .filter(|team| {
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
}

fn record_matches(rec: &SessionRecord, registry: &AgentRegistry, needle: &str) -> bool {
    let kind = rec
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&rec.command));
    let meta = &rec.meta;
    [
        Some(rec.id.as_str()),
        rec.name.as_deref(),
        Some(rec.cwd.as_str()),
        Some(kind.as_str()),
        meta.team_name.as_deref(),
        meta.team_id.as_deref(),
        meta.agent_session_hash.as_deref(),
        meta.task_summary.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(rec.command.iter().map(String::as_str))
    .any(|field| field.to_ascii_lowercase().contains(needle))
}

/// Modal input draft for spawning a new managed session (`+ New Session`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NewSessionDraft {
    /// Whether the `+ New Session` overlay modal is visible.
    pub open: bool,
    /// Optional human-readable session name.
    pub name: String,
    /// Command line string (blank defaults to `$SHELL`).
    pub command: String,
    /// `false` focuses `name`, `true` focuses `command`.
    pub focus_command: bool,
}

impl NewSessionDraft {
    /// Opens a fresh modal draft with empty fields.
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.name.clear();
        self.command.clear();
        self.focus_command = false;
    }

    /// Closes the modal draft without spawning.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Switches keyboard focus between `name` and `command`.
    pub fn toggle_focus(&mut self) {
        self.focus_command = !self.focus_command;
    }

    /// Appends text to the currently focused modal field.
    pub fn push_str(&mut self, text: &str) {
        if self.focus_command {
            self.command.push_str(text);
        } else {
            self.name.push_str(text);
        }
    }

    /// Deletes the last character from the currently focused modal field.
    pub fn backspace(&mut self) {
        if self.focus_command {
            self.command.pop();
        } else {
            self.name.pop();
        }
    }

    /// Extracts `(name, command_argv)` ready for `session.spawn`.
    pub fn to_spawn_args(&self) -> (Option<String>, Vec<String>) {
        let name = {
            let trimmed = self.name.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        (name, split_command_line(&self.command))
    }
}

/// Splits a command line, keeping quoted strings and escaped whitespace intact.
pub fn split_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_arg = false;
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                in_arg = true;
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                in_arg = true;
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else if ch == '"' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!("only ' and \" open a quote"),
            None => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        in_arg = true;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_arg = true;
                } else if ch.is_whitespace() {
                    if in_arg {
                        args.push(std::mem::take(&mut current));
                        in_arg = false;
                    }
                } else {
                    current.push(ch);
                    in_arg = true;
                }
            }
        }
    }

    if in_arg || quote.is_some() {
        args.push(current);
    }
    args
}

/// Formats an argument vector into a shell-copyable command string.
pub fn format_command_for_copy(argv: &[String]) -> String {
    if argv.is_empty() {
        return "$SHELL".to_owned();
    }
    argv.iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\' | '$' | '`'))
            {
                let escaped = arg.replace('\'', "'\\''");
                format!("'{escaped}'")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Formats an elapsed attention wait duration from `(since_ms, now_ms)`.
pub fn format_wait_duration(since_ms: u64, now_ms: u64) -> String {
    let elapsed_secs = now_ms.saturating_sub(since_ms) / 1_000;
    if elapsed_secs < 60 {
        format!("{elapsed_secs}s")
    } else if elapsed_secs < 3_600 {
        let mins = elapsed_secs / 60;
        let secs = elapsed_secs % 60;
        format!("{mins}m {secs:02}s")
    } else {
        let hours = elapsed_secs / 3_600;
        let mins = (elapsed_secs % 3_600) / 60;
        format!("{hours}h {mins:02}m")
    }
}

/// Marks `pane_id` live only when `session_id` is the session the layout still wants.
pub fn note_live_pane(
    attached: &mut HashMap<PaneId, String>,
    layout: &WorkspaceLayout,
    pane_id: PaneId,
    session_id: &str,
) -> bool {
    if layout.session_for_pane(pane_id) != Some(session_id) {
        return false;
    }
    attached.insert(pane_id, session_id.to_owned());
    true
}

/// Pure, window-independent UI state for `wells-app`.
#[derive(Debug, Clone)]
pub struct AppState {
    /// All known sessions sorted in Attention Inbox urgency order.
    pub sessions: Vec<SessionInfo>,
    /// Persistent workspace layout (recursive split tree tabs, team filter, inspector open).
    pub layout: WorkspaceLayout,
    /// Currently attached live pane -> session ID map.
    pub live_panes: HashMap<PaneId, String>,
    /// Sessions of remote machines, kept apart from [`Self::sessions`] (ADR-0033).
    pub remote_sessions: RemoteSessions,
    /// Agent adapter registry used to resolve icons, brand colors, and native resume commands.
    pub registry: AgentRegistry,
    /// Whether the background client is currently connected to `wells-core`.
    pub daemon_connected: bool,
    /// Transient status banner shown in the bottom bar.
    pub status_banner: Option<String>,
    pub banner_expiry: Option<(String, std::time::Instant)>,
    /// Persistent warning when the connected daemon is a different build than this app.
    pub daemon_version_warning: Option<String>,
    /// `+ New Session` modal draft.
    pub new_session: NewSessionDraft,
    /// Draft text in the bottom quick-reply bar.
    pub quick_reply: String,
    /// Whether keyboard focus is currently captured by the bottom quick-reply input.
    pub quick_reply_focused: bool,
    /// Draft text in the top Needs You Banner inline Quick Reply input.
    pub banner_reply_draft: String,
    /// Whether keyboard focus is currently captured by the Needs You Banner Quick Reply input.
    pub banner_reply_focused: bool,
    /// Selected index into [`Self::needs_you_queue`] for multi-blocked navigation.
    pub banner_selected_index: usize,
    /// Cached asynchronous Inspector data for the currently inspected session.
    pub inspector_cache: Option<InspectorData>,
    /// Searchable Agent History & Team Revive drawer state.
    pub history: HistoryDrawerState,
    /// Unified cross-Space unread state machine and reconnect-safe notification deduplicator (`F30`).
    pub attention: AttentionTracker,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new(WorkspaceLayout::default())
    }
}

impl AppState {
    pub fn flash_banner(&mut self, text: &str, ttl: std::time::Duration, now: std::time::Instant) {
        self.status_banner = Some(text.to_owned());
        self.banner_expiry = Some((text.to_owned(), now + ttl));
    }

    pub fn expire_banner(&mut self, now: std::time::Instant) -> bool {
        let Some((text, deadline)) = &self.banner_expiry else {
            return false;
        };
        if self.status_banner.as_deref() != Some(text.as_str()) {
            self.banner_expiry = None;
            return false;
        }
        if now < *deadline {
            return false;
        }
        self.banner_expiry = None;
        self.status_banner = None;
        true
    }

    /// Creates a new [`AppState`] initialized with the given [`WorkspaceLayout`] and default registry.
    pub fn new(layout: WorkspaceLayout) -> Self {
        Self::with_registry(layout, AgentRegistry::load_default())
    }

    /// Creates a new [`AppState`] with an explicit [`AgentRegistry`] (ideal for deterministic tests).
    pub fn with_registry(mut layout: WorkspaceLayout, registry: AgentRegistry) -> Self {
        layout.normalize();
        Self {
            sessions: Vec::new(),
            layout,
            live_panes: HashMap::new(),
            remote_sessions: RemoteSessions::default(),
            registry,
            daemon_connected: false,
            status_banner: None,
            banner_expiry: None,
            daemon_version_warning: None,
            new_session: NewSessionDraft::default(),
            quick_reply: String::new(),
            quick_reply_focused: false,
            banner_reply_draft: String::new(),
            banner_reply_focused: false,
            banner_selected_index: 0,
            inspector_cache: None,
            history: HistoryDrawerState::default(),
            attention: AttentionTracker::default(),
        }
    }

    /// Returns the working directory of the currently focused pane's session (preferring
    /// `worktree_path` when set), falling back to the active Space's `default_cwd`, used to
    /// inherit `cwd` on `⌘D`, `⌘⇧D`, and `⌘T`.
    pub fn focused_session_cwd(&self) -> Option<String> {
        if let Some(session) = self.session_for_pane_scoped(self.layout.focused_pane_id()) {
            let cwd = session
                .meta
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| session.cwd.trim());
            if !cwd.is_empty() {
                return Some(cwd.to_owned());
            }
        }
        self.layout.active_space().default_cwd.clone()
    }

    /// Computes per-Space status rollups (`Needs You`, `Working`, and unread counts from
    /// [`Self::attention`]) across all tabs, split panes, and unpaned child subagents belonging
    /// to mounted sessions in each Space, keeping Spaces strictly orthogonal to Team membership.
    /// Active teams that have members in this daemon but none still running.
    pub fn teams_to_archive(&self) -> Vec<String> {
        self.history
            .teams
            .iter()
            .filter(|record| record.archived_at_ms.is_none())
            .filter(|record| {
                let mut members = self
                    .sessions
                    .iter()
                    .filter(|s| s.meta.team_id.as_deref() == Some(record.team_id.as_str()))
                    .peekable();
                members.peek().is_some() && members.all(|s| s.process.is_exited())
            })
            .map(|record| record.team_id.clone())
            .collect()
    }

    /// Sessions the team views (Dashboard, Flow, sidebar) group under `team_id`; empty when the
    /// team is archived.
    pub fn team_member_sessions(&self, team_id: &str) -> Vec<&SessionInfo> {
        let archived = self
            .history
            .teams
            .iter()
            .any(|record| record.team_id == team_id && record.archived_at_ms.is_some());
        if archived {
            return Vec::new();
        }
        self.sessions
            .iter()
            .filter(|s| s.meta.team_id.as_deref() == Some(team_id))
            .collect()
    }

    pub fn space_summaries(&self) -> Vec<SpaceSummary> {
        let mounted = self.layout.mounted_session_ids();
        let mut unpaned_children: HashMap<&str, Vec<&str>> = HashMap::new();
        for session in &self.sessions {
            let sid = session.id.as_str();
            if mounted.contains(sid) {
                continue;
            }
            if let Some(parent_id) = session.meta.parent_session_id.as_ref()
                && parent_id.as_str() != sid
            {
                unpaned_children
                    .entry(parent_id.as_str())
                    .or_default()
                    .push(sid);
            }
        }

        self.layout
            .spaces
            .iter()
            .enumerate()
            .map(|(idx, space)| {
                let scope = space.scope();
                let mut seen_sessions: HashSet<String> = HashSet::new();
                let mut queue: Vec<String> = space.session_ids();
                let mut needs_you_count = 0usize;
                let mut working_count = 0usize;
                let mut space_sids: Vec<String> = Vec::new();
                while let Some(sid) = queue.pop() {
                    if !seen_sessions.insert(sid.clone()) {
                        continue;
                    }
                    if scope.is_local()
                        && let Some(children) = unpaned_children.get(sid.as_str())
                    {
                        for &child_id in children {
                            queue.push(child_id.to_owned());
                        }
                    }
                    if let Some(session) =
                        self.session_by_key(&SessionKey::new(scope.clone(), &sid))
                        && !session.process.is_exited()
                    {
                        match session.status.state {
                            AgentState::Blocked => needs_you_count += 1,
                            AgentState::Working => working_count += 1,
                            _ => {}
                        }
                    }
                    space_sids.push(sid);
                }
                if !scope.is_local() {
                    space_sids.clear();
                }
                let unread_count = self
                    .attention
                    .unread_count_for(space_sids.iter().map(String::as_str));
                let unread_done_count = self
                    .attention
                    .unread_done_count_for(space_sids.iter().map(String::as_str));
                SpaceSummary {
                    id: space.id.clone(),
                    name: space.display_name(),
                    machine: space.machine.clone(),
                    default_cwd: space.default_cwd.clone(),
                    tab_count: space.tabs.len(),
                    pane_count: space.pane_count(),
                    needs_you_count,
                    working_count,
                    unread_count,
                    unread_done_count,
                    active: idx == self.layout.active_space,
                }
            })
            .collect()
    }

    /// Marks `session_id` as read in [`Self::attention`], syncing its current watermark so
    /// subsequent daemon reconnects never resurrect it as unread or fire duplicate alerts.
    pub fn mark_session_read(&mut self, session_id: &str) -> bool {
        let session = self.session_by_id(session_id).cloned();
        self.attention.mark_read(session_id, session.as_ref())
    }

    /// Records a daemon disconnect while preserving [`Self::attention`] watermarks and unread state
    /// so the subsequent reconnect snapshot is deduplicated cleanly.
    pub fn on_daemon_disconnected(&mut self) {
        self.daemon_connected = false;
        self.attention.on_disconnected();
    }

    /// Inserts or updates `session` in [`Self::sessions`] and re-sorts by urgency.
    pub fn upsert_session(&mut self, session: SessionInfo) {
        if let Some(existing) = self.sessions.iter_mut().find(|s| s.id == session.id) {
            *existing = session;
        } else {
            self.sessions.push(session);
        }
        self.sort_sessions();
    }

    /// Clears focus from all overlay/inline text inputs so keystrokes return to the focused pane.
    pub fn clear_text_focus(&mut self) {
        self.quick_reply_focused = false;
        self.banner_reply_focused = false;
        self.history.search_focused = false;
    }

    /// Looks up a session by exact session ID string.
    pub fn session_by_id(&self, id: &str) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| s.id.as_str() == id)
    }

    /// Resolves brand icon & accent metadata for `session`.
    pub fn agent_visual_for(&self, session: &SessionInfo) -> AgentVisual {
        resolve_agent_visual(
            &self.registry,
            if session.meta.agent_kind.as_ref() == Some(&AgentKind::Shell) {
                session
                    .meta
                    .foreground_agent
                    .as_ref()
                    .or(session.meta.agent_kind.as_ref())
            } else {
                session.meta.agent_kind.as_ref()
            },
            &session.command,
        )
    }

    /// Resolves brand icon & accent metadata for a persisted [`SessionRecord`].
    pub fn agent_visual_for_record(&self, record: &SessionRecord) -> AgentVisual {
        resolve_agent_visual(
            &self.registry,
            record.meta.agent_kind.as_ref(),
            &record.command,
        )
    }

    /// Derives the top Team Tabs (`All` + each distinct active team sorted deterministically).
    pub fn team_tabs(&self) -> Vec<TeamTabItem> {
        let mut all_running = 0usize;
        let mut all_needs_you = 0usize;
        let mut by_team: BTreeMap<String, (String, usize, usize, usize)> = BTreeMap::new();

        for session in &self.sessions {
            let running = !session.process.is_exited();
            let needs_you = running && session.status.state == AgentState::Blocked;
            if running {
                all_running += 1;
            }
            if needs_you {
                all_needs_you += 1;
            }

            if let Some(ref tid) = session.meta.team_id {
                let label = session
                    .meta
                    .team_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        self.history
                            .teams
                            .iter()
                            .find(|t| t.team_id == *tid)
                            .map(|t| t.name.clone())
                    })
                    .unwrap_or_else(|| tid.clone());
                let entry = by_team
                    .entry(tid.clone())
                    .or_insert_with(|| (label, 0, 0, 0));
                entry.1 += 1;
                if running {
                    entry.2 += 1;
                }
                if needs_you {
                    entry.3 += 1;
                }
            }
        }

        let mut tabs = Vec::with_capacity(1 + by_team.len());
        tabs.push(TeamTabItem {
            team_id: None,
            label: "All".to_owned(),
            total_count: self.sessions.len(),
            running_count: all_running,
            needs_you_count: all_needs_you,
        });

        let mut team_tabs: Vec<TeamTabItem> = by_team
            .into_iter()
            .map(
                |(team_id, (label, total_count, running_count, needs_you_count))| TeamTabItem {
                    team_id: Some(team_id),
                    label,
                    total_count,
                    running_count,
                    needs_you_count,
                },
            )
            .collect();
        team_tabs.sort_by(|a, b| {
            a.label
                .to_ascii_lowercase()
                .cmp(&b.label.to_ascii_lowercase())
                .then_with(|| a.team_id.cmp(&b.team_id))
        });

        tabs.extend(team_tabs);
        tabs
    }

    /// Returns sessions matching both the active Team Tab and [`SessionFilter`] in urgency order.
    pub fn filtered_sessions(&self) -> Vec<&SessionInfo> {
        let active_team = self.layout.active_team_tab.as_deref();
        self.sessions
            .iter()
            .filter(|session| {
                if let Some(team_tab) = active_team {
                    let id_match = session.meta.team_id.as_deref() == Some(team_tab);
                    let name_match = session.meta.team_name.as_deref() == Some(team_tab);
                    if !id_match && !name_match {
                        return false;
                    }
                }
                match self.layout.filter {
                    SessionFilter::All => true,
                    SessionFilter::Attention => {
                        !session.process.is_exited()
                            && matches!(
                                session.status.state,
                                AgentState::Blocked | AgentState::Error
                            )
                    }
                    SessionFilter::Running => !session.process.is_exited(),
                    SessionFilter::Exited => session.process.is_exited(),
                }
            })
            .collect()
    }

    /// Builds grouped Team Hierarchy sidebar sections (`LEAD` first, then indented workers)
    /// followed by a `Solo` section for non-team sessions.
    pub fn sidebar_sections(&self) -> Vec<SidebarSection> {
        let visible = self.filtered_sessions();
        let mut team_groups: BTreeMap<String, Vec<&SessionInfo>> = BTreeMap::new();
        let mut solo_sessions: Vec<&SessionInfo> = Vec::new();

        for session in visible {
            if self
                .layout
                .is_sidebar_session_dismissed(session.id.as_str())
            {
                continue;
            }
            if let Some(ref tid) = session.meta.team_id {
                team_groups.entry(tid.clone()).or_default().push(session);
            } else {
                solo_sessions.push(session);
            }
        }

        let mut sections: Vec<SidebarSection> = Vec::new();

        for (team_id, members) in team_groups {
            let team_record = self.history.teams.iter().find(|t| t.team_id == team_id);
            let title = members
                .iter()
                .find_map(|s| {
                    s.meta
                        .team_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| team_record.map(|t| t.name.clone()))
                .unwrap_or_else(|| team_id.clone());

            let running_count = members.iter().filter(|s| !s.process.is_exited()).count();
            let needs_you_count = members
                .iter()
                .filter(|s| !s.process.is_exited() && s.status.state == AgentState::Blocked)
                .count();

            let recorded_lead_id = team_record.and_then(|t| t.lead_session_id.as_ref());
            let mut lead: Option<&SessionInfo> = None;
            let mut workers: Vec<&SessionInfo> = Vec::new();

            // First pass: identify Lead (prefer explicit TeamRole::Lead or recorded lead_session_id).
            for s in &members {
                let is_lead = (s.meta.role == TeamRole::Lead
                    || recorded_lead_id.is_some_and(|lid| lid == &s.id))
                    && lead.is_none();
                if is_lead {
                    lead = Some(*s);
                } else {
                    workers.push(*s);
                }
            }

            // Build parent-child tree for workers (preserving urgency ordering among siblings).
            let worker_ids: HashSet<&SessionId> = workers.iter().map(|w| &w.id).collect();
            let mut children_by_parent: HashMap<&SessionId, Vec<&SessionInfo>> = HashMap::new();
            let mut top_level_workers: Vec<&SessionInfo> = Vec::new();

            for worker in &workers {
                match worker.meta.parent_session_id.as_ref() {
                    Some(parent_id)
                        if worker_ids.contains(parent_id) && parent_id != &worker.id =>
                    {
                        children_by_parent
                            .entry(parent_id)
                            .or_default()
                            .push(*worker);
                    }
                    _ => top_level_workers.push(*worker),
                }
            }

            let mut rows = Vec::with_capacity(members.len());
            if let Some(lead_session) = lead {
                rows.push(SidebarMemberRow {
                    session_id: lead_session.id.as_str().to_owned(),
                    depth: 0,
                    is_lead: true,
                    is_worker: false,
                });
            }

            let mut visited: HashSet<&SessionId> = HashSet::new();
            fn visit<'a>(
                member: &'a SessionInfo,
                depth: usize,
                children_by_parent: &HashMap<&'a SessionId, Vec<&'a SessionInfo>>,
                visited: &mut HashSet<&'a SessionId>,
                rows: &mut Vec<SidebarMemberRow>,
            ) {
                if !visited.insert(&member.id) {
                    return;
                }
                rows.push(SidebarMemberRow {
                    session_id: member.id.as_str().to_owned(),
                    depth,
                    is_lead: false,
                    is_worker: true,
                });
                if let Some(children) = children_by_parent.get(&member.id) {
                    for child in children {
                        visit(child, depth + 1, children_by_parent, visited, rows);
                    }
                }
            }

            let base_worker_depth = usize::from(lead.is_some());
            for worker in top_level_workers {
                visit(
                    worker,
                    base_worker_depth,
                    &children_by_parent,
                    &mut visited,
                    &mut rows,
                );
            }
            for worker in workers {
                if !visited.contains(&worker.id) {
                    visit(
                        worker,
                        base_worker_depth,
                        &children_by_parent,
                        &mut visited,
                        &mut rows,
                    );
                }
            }

            sections.push(SidebarSection {
                team_id: Some(team_id),
                title,
                needs_you_count,
                running_count,
                rows,
            });
        }

        // Prioritize teams that currently have `Needs You` members, then sort deterministically.
        sections.sort_by(|a, b| {
            let a_urgent = a.needs_you_count > 0;
            let b_urgent = b.needs_you_count > 0;
            b_urgent
                .cmp(&a_urgent)
                .then_with(|| b.needs_you_count.cmp(&a.needs_you_count))
                .then_with(|| {
                    a.title
                        .to_ascii_lowercase()
                        .cmp(&b.title.to_ascii_lowercase())
                })
                .then_with(|| a.team_id.cmp(&b.team_id))
        });

        if !solo_sessions.is_empty() {
            let running_count = solo_sessions
                .iter()
                .filter(|s| !s.process.is_exited())
                .count();
            let needs_you_count = solo_sessions
                .iter()
                .filter(|s| !s.process.is_exited() && s.status.state == AgentState::Blocked)
                .count();
            let rows = solo_sessions
                .into_iter()
                .map(|s| SidebarMemberRow {
                    session_id: s.id.as_str().to_owned(),
                    depth: 0,
                    is_lead: false,
                    is_worker: false,
                })
                .collect();
            sections.push(SidebarSection {
                team_id: None,
                title: "Solo".to_owned(),
                needs_you_count,
                running_count,
                rows,
            });
        }

        sections
    }

    /// Returns all running `Blocked` (`Needs You`) sessions sorted **oldest waiting first**.
    pub fn needs_you_queue(&self) -> Vec<NeedsYouItem> {
        let mut items: Vec<NeedsYouItem> = self
            .sessions
            .iter()
            .filter(|s| !s.process.is_exited() && s.status.state == AgentState::Blocked)
            .map(|s| {
                let attention = s.status.attention.as_ref();
                let since_ms = attention
                    .map(|a| a.since_ms)
                    .unwrap_or(s.status.updated_at_ms);
                let reason = attention
                    .and_then(|a| a.reason.clone())
                    .or_else(|| s.status.message.clone())
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or_else(|| "Needs your input".to_owned());
                let inferred = attention.is_some_and(|a| a.inferred);
                let choices = attention.map(|a| a.choices.clone()).unwrap_or_default();
                let display_name = s
                    .name
                    .clone()
                    .unwrap_or_else(|| s.id.as_str().chars().take(8).collect());
                let team_name = s.meta.team_name.clone().or_else(|| {
                    s.meta.team_id.as_ref().and_then(|tid| {
                        self.history
                            .teams
                            .iter()
                            .find(|t| &t.team_id == tid)
                            .map(|t| t.name.clone())
                    })
                });
                NeedsYouItem {
                    session_id: s.id.as_str().to_owned(),
                    display_name,
                    team_id: s.meta.team_id.clone(),
                    team_name,
                    agent: self.agent_visual_for(s),
                    reason,
                    inferred,
                    since_ms,
                    choices,
                }
            })
            .collect();

        items.sort_by(|a, b| {
            a.since_ms
                .cmp(&b.since_ms)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        items
    }

    /// Returns the currently highlighted Needs You item from the banner queue, if any.
    pub fn active_needs_you_item(&self) -> Option<NeedsYouItem> {
        let queue = self.needs_you_queue();
        if queue.is_empty() {
            return None;
        }
        let idx = self.banner_selected_index.min(queue.len() - 1);
        queue.into_iter().nth(idx)
    }

    /// Cycles the active item shown in the top Needs You Banner.
    pub fn cycle_needs_you_selection(&mut self) {
        let len = self.needs_you_queue().len();
        if len == 0 {
            self.banner_selected_index = 0;
        } else {
            self.banner_selected_index = (self.banner_selected_index + 1) % len;
        }
    }

    /// Builds the Agent Inspector ViewModel for the currently active/focused session.
    pub fn inspector_view_model(&self) -> Option<InspectorViewModel> {
        let active_id = self.layout.active_local_session_id()?;
        let session = self.session_by_id(active_id)?;
        let cache = self
            .inspector_cache
            .as_ref()
            .filter(|c| c.session_id == active_id);

        let agent = self.agent_visual_for(session);
        let agent_session_hash = session
            .meta
            .agent_session_hash
            .clone()
            .or_else(|| cache.and_then(|c| c.persisted_hash.clone()));

        let resume_argv = self.registry.build_resume_command_for(
            Some(&agent.kind),
            &session.command,
            agent_session_hash.as_deref(),
        );
        let adapter_supports_resume = self
            .registry
            .get(&agent.kind)
            .is_some_and(|a| !a.resume_args.is_empty());
        let has_native_resume = agent_session_hash
            .as_deref()
            .map(str::trim)
            .is_some_and(|h| !h.is_empty())
            && adapter_supports_resume;
        let resume_command = format_command_for_copy(&resume_argv);

        let team_name = session.meta.team_name.clone().or_else(|| {
            session.meta.team_id.as_ref().and_then(|tid| {
                self.history
                    .teams
                    .iter()
                    .find(|t| &t.team_id == tid)
                    .map(|t| t.name.clone())
            })
        });

        let display_name = session
            .name
            .clone()
            .unwrap_or_else(|| session.id.as_str().chars().take(8).collect());
        let can_promote_lead =
            session.meta.team_id.is_some() && session.meta.role != TeamRole::Lead;

        Some(InspectorViewModel {
            session_id: session.id.as_str().to_owned(),
            display_name,
            agent,
            role: session.meta.role,
            team_id: session.meta.team_id.clone(),
            team_name,
            parent_session_id: session
                .meta
                .parent_session_id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            agent_session_hash,
            resume_command,
            has_native_resume,
            cwd: session.cwd.clone(),
            worktree_path: session.meta.worktree_path.clone(),
            task_summary: session.meta.task_summary.clone(),
            process_running: !session.process.is_exited(),
            state: session.status.state,
            git: cache.and_then(|c| c.git.clone()),
            timeline: cache.map(|c| c.timeline.clone()).unwrap_or_default(),
            can_promote_lead,
            first_message_warning: wells_core::first_message_state(
                &session.labels,
                session.process.is_exited(),
            )
            .and_then(|state| state.warning()),
        })
    }

    /// Computes live Attention Inbox summary counters across all tracked sessions.
    pub fn attention_counts(&self) -> AttentionCounts {
        let mut counts = AttentionCounts {
            total: self.sessions.len(),
            ..AttentionCounts::default()
        };
        for session in &self.sessions {
            if session.process.is_exited() {
                counts.exited += 1;
                continue;
            }
            match session.status.state {
                AgentState::Blocked => counts.blocked += 1,
                AgentState::Error => counts.error += 1,
                AgentState::Working => counts.working += 1,
                AgentState::Done => counts.done += 1,
                AgentState::Idle => counts.idle += 1,
            }
        }
        counts
    }

    /// Replaces the full session list (e.g. after `session.list`), sorts by urgency, reconciles
    /// [`Self::attention`] watermarks, and clears any pane bindings pointing at sessions that no
    /// longer exist.
    ///
    /// Returns the [`PaneId`]s whose bindings were cleared.
    pub fn apply_sessions(&mut self, sessions: Vec<SessionInfo>) -> Vec<PaneId> {
        self.reconcile_sessions_with_alerts(sessions).0
    }

    /// Replaces the full session list, reconciles [`Self::attention`] with reconnect-safe
    /// deduplication, clears vanished pane bindings, and returns `(cleared_panes, new_alerts)`.
    pub fn reconcile_sessions_with_alerts(
        &mut self,
        sessions: Vec<SessionInfo>,
    ) -> (Vec<PaneId>, Vec<AttentionAlert>) {
        self.sessions = sessions;
        self.sort_sessions();

        let existing_ids: HashSet<String> = self
            .sessions
            .iter()
            .map(|s| s.id.as_str().to_owned())
            .collect();
        self.layout
            .retain_dismissed_sessions(|id| existing_ids.contains(id));
        let cleared = self.layout.retain_sessions(|id| existing_ids.contains(id));
        for pane_id in &cleared {
            self.live_panes.remove(pane_id);
        }
        if let Some(ref active_tab) = self.layout.active_team_tab {
            let exists = self
                .sessions
                .iter()
                .any(|s| s.meta.team_id.as_deref() == Some(active_tab.as_str()));
            if !exists {
                self.layout.active_team_tab = None;
            }
        }
        let focused = self.layout.active_local_session_id().map(str::to_owned);
        let alerts = self
            .attention
            .reconcile_sessions(&self.sessions, focused.as_deref());
        (cleared, alerts)
    }

    /// Applies an incremental [`DaemonEvent`], preserving existing pane selections stably
    /// unless a session was removed.
    ///
    /// Returns the [`PaneId`]s whose bindings were cleared (non-empty only on `SessionRemoved`).
    pub fn apply_event(&mut self, event: &DaemonEvent) -> Vec<PaneId> {
        self.apply_event_with_alert(event).0
    }

    /// Applies an incremental [`DaemonEvent`], updates [`Self::attention`] with deduplication,
    /// and returns `(cleared_panes, optional_new_alert)`.
    pub fn apply_event_with_alert(
        &mut self,
        event: &DaemonEvent,
    ) -> (Vec<PaneId>, Option<AttentionAlert>) {
        let mut cleared = Vec::new();
        let mut alert = None;
        let focused = self.layout.active_local_session_id().map(str::to_owned);
        match event {
            DaemonEvent::SessionSpawned { session, .. } => {
                self.upsert_session(session.clone());
            }
            DaemonEvent::SessionStatusChanged {
                session_id,
                previous,
                current,
                ..
            } => {
                let mut updated_snapshot = None;
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.status = current.clone();
                    updated_snapshot = Some(existing.clone());
                    self.sort_sessions();
                }
                if let Some(ref snapshot) = updated_snapshot {
                    alert = self.attention.on_status_changed(
                        snapshot,
                        previous.state,
                        focused.as_deref(),
                    );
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
                exit_code,
                signal,
                timestamp_ms,
                ..
            } => {
                let mut exited_info = None;
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    let prev_state = existing.status.state;
                    existing.process = ProcessState::Exited {
                        exit_code: *exit_code,
                        signal: signal.clone(),
                        exited_at_ms: *timestamp_ms,
                    };
                    exited_info = Some((existing.clone(), prev_state));
                    self.sort_sessions();
                }
                if let Some((ref snapshot, prev_state)) = exited_info {
                    alert =
                        self.attention
                            .on_session_exited(snapshot, prev_state, focused.as_deref());
                }
            }
            DaemonEvent::SessionRemoved { session_id, .. } => {
                self.sessions.retain(|s| &s.id != session_id);
                self.attention.on_session_removed(session_id.as_str());
                cleared = self.layout.close_session_panes_in(&SessionKey::new(
                    MachineScope::Local,
                    session_id.as_str(),
                ));
                for pane_id in &cleared {
                    self.live_panes.remove(pane_id);
                }
                if self
                    .inspector_cache
                    .as_ref()
                    .is_some_and(|c| c.session_id == session_id.as_str())
                {
                    self.inspector_cache = None;
                }
            }
        }
        (cleared, alert)
    }

    /// Sorts [`Self::sessions`] by Attention Inbox urgency:
    /// `Blocked` > `Error` > `Working` > `Done` > `Idle` > `Exited`,
    /// tie-breaking by `updated_at_ms` desc -> `created_at_ms` desc -> `id` asc.
    pub fn sort_sessions(&mut self) {
        self.sessions.sort_by(compare_session_urgency);
    }
}

/// Urgency rank for Attention Inbox sorting (lower number = higher priority).
pub fn session_urgency_rank(session: &SessionInfo) -> u8 {
    if session.process.is_exited() {
        return 5;
    }
    match session.status.state {
        AgentState::Blocked => 0,
        AgentState::Error => 1,
        AgentState::Working => 2,
        AgentState::Done => 3,
        AgentState::Idle => 4,
    }
}

/// Deterministic comparator implementing Attention Inbox urgency ordering.
pub fn compare_session_urgency(a: &SessionInfo, b: &SessionInfo) -> Ordering {
    session_urgency_rank(a)
        .cmp(&session_urgency_rank(b))
        .then_with(|| b.status.updated_at_ms.cmp(&a.status.updated_at_ms))
        .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
mod tests {
    use wells_core::SESSION_RECORD_SCHEMA_VERSION;
    use wells_protocol::{
        AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionMeta,
    };

    use super::*;

    #[test]
    fn a_flashed_banner_clears_after_its_ttl_unless_replaced() {
        let start = std::time::Instant::now();
        let ttl = std::time::Duration::from_secs(4);
        let mut state = AppState::default();
        state.flash_banner("Connected", ttl, start);
        assert!(!state.expire_banner(start + std::time::Duration::from_secs(1)));
        assert_eq!(state.status_banner.as_deref(), Some("Connected"));
        assert!(state.expire_banner(start + ttl));
        assert_eq!(state.status_banner, None);

        state.flash_banner("Connected", ttl, start);
        state.status_banner = Some("Disconnected".to_owned());
        assert!(!state.expire_banner(start + ttl));
        assert_eq!(state.status_banner.as_deref(), Some("Disconnected"));
        assert_eq!(state.banner_expiry, None);
    }

    fn mk_session(
        id: &str,
        state: AgentState,
        exited: bool,
        updated_at_ms: u64,
        created_at_ms: u64,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: Some(format!("name-{id}")),
            labels: std::collections::BTreeMap::new(),
            command: vec!["zsh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process: if exited {
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: updated_at_ms,
                }
            } else {
                ProcessState::Running { pid: 100 }
            },
            status: AgentStatus {
                state,
                app: Some("claude".into()),
                message: Some(format!("msg-{id}")),
                updated_at_ms,
                attention: None,
            },
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn teams_close_only_after_every_known_member_exited() {
        let record = |id: &str, archived: Option<u64>| TeamRecord {
            schema_version: 1,
            team_id: id.into(),
            name: id.into(),
            lead_session_id: None,
            member_session_ids: Vec::new(),
            cwd: "/w".into(),
            created_at_ms: 0,
            archived_at_ms: archived,
            notes: None,
        };
        let member = |id: &str, team: &str, exited: bool| {
            let mut s = mk_session(id, AgentState::Idle, exited, 1, 1);
            s.meta.team_id = Some(team.into());
            s
        };
        let mut state = AppState::default();
        state.history.teams = vec![
            record("done", None),
            record("live", None),
            record("fresh", None),
            record("old", Some(5)),
        ];
        state.sessions = vec![
            member("a", "done", true),
            member("b", "done", true),
            member("c", "live", true),
            member("d", "live", false),
            member("e", "old", true),
        ];
        assert_eq!(state.teams_to_archive(), ["done".to_owned()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_team_session(
        id: &str,
        name: &str,
        kind: AgentKind,
        team_id: &str,
        team_name: &str,
        role: TeamRole,
        parent: Option<&str>,
        state: AgentState,
        updated_at_ms: u64,
    ) -> SessionInfo {
        let mut s = mk_session(id, state, false, updated_at_ms, updated_at_ms);
        s.name = Some(name.into());
        s.command = vec![kind.as_str().to_owned()];
        s.meta = SessionMeta {
            agent_kind: Some(kind),
            team_id: Some(team_id.into()),
            team_name: Some(team_name.into()),
            role,
            parent_session_id: parent.map(SessionId::new),
            agent_session_hash: None,
            task_summary: None,
            foreground_agent: None,
            worktree_path: None,
        };
        s
    }

    #[test]
    fn agent_visual_maps_all_8_builtin_kinds_and_custom() {
        let registry = AgentRegistry::builtin();
        let expected = [
            (AgentKind::Agy, "◈", "agy", "AGY", 0x6366F1),
            (AgentKind::Claude, "✦", "claude", "CLD", 0xD97757),
            (AgentKind::Codex, "⌘", "codex", "CDX", 0x10A37F),
            (AgentKind::Grok, "𝕏", "grok", "GRK", 0xE5E7EB),
            (AgentKind::Gemini, "✧", "gemini", "GEM", 0x4285F4),
            (AgentKind::Cursor, "▸", "cursor", "CUR", 0x38BDF8),
            (AgentKind::Opencode, "⬡", "opencode", "OPC", 0xA855F7),
            (AgentKind::Shell, "$", "shell", "SH", 0x94A3B8),
        ];

        for (kind, glyph, key, code, rgb_val) in expected {
            let visual = resolve_agent_visual(&registry, Some(&kind), &[]);
            assert_eq!(visual.kind, kind);
            assert_eq!(visual.icon_glyph, glyph);
            assert_eq!(visual.icon_key, key);
            assert_eq!(visual.short_code, code);
            assert_eq!(visual.accent_rgb, rgb_val);
        }

        // Custom unknown kind falls back gracefully.
        let custom = resolve_agent_visual(&registry, Some(&AgentKind::Custom("aider".into())), &[]);
        assert_eq!(custom.display_name, "aider");
        assert_eq!(custom.short_code, "AID");
        assert_eq!(custom.accent_rgb, DEFAULT_AGENT_ACCENT_RGB);

        // Auto-detection from command when `agent_kind` is None.
        let detected = resolve_agent_visual(&registry, None, &["codex".into(), "--full".into()]);
        assert_eq!(detected.kind, AgentKind::Codex);
        assert_eq!(detected.accent_rgb, 0x10A37F);

        assert_eq!(parse_hex_rgb("#38BDF8"), Some(0x38BDF8));
        assert_eq!(parse_hex_rgb("not-hex"), None);
    }

    #[test]
    fn attention_inbox_sorts_by_urgency_then_recency_then_id() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_session("s-exited", AgentState::Blocked, true, 900, 900),
            mk_session("s-idle", AgentState::Idle, false, 800, 800),
            mk_session("s-done", AgentState::Done, false, 700, 700),
            mk_session("s-working", AgentState::Working, false, 600, 600),
            mk_session("s-error", AgentState::Error, false, 500, 500),
            mk_session("s-blocked-old", AgentState::Blocked, false, 100, 100),
            mk_session("s-blocked-b", AgentState::Blocked, false, 200, 150),
            mk_session("s-blocked-a", AgentState::Blocked, false, 200, 150),
        ]);

        let ids: Vec<&str> = state.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "s-blocked-a",
                "s-blocked-b",
                "s-blocked-old",
                "s-error",
                "s-working",
                "s-done",
                "s-idle",
                "s-exited",
            ]
        );

        let counts = state.attention_counts();
        assert_eq!(counts.blocked, 3);
        assert_eq!(counts.error, 1);
        assert_eq!(counts.working, 1);
        assert_eq!(counts.done, 1);
        assert_eq!(counts.idle, 1);
        assert_eq!(counts.exited, 1);
        assert_eq!(counts.total, 8);
        assert_eq!(counts.needs_attention(), 4);
    }

    #[test]
    fn team_tabs_derivation_and_filtering() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_team_session(
                "s-zeta-lead",
                "zeta-lead",
                AgentKind::Claude,
                "t-zeta",
                "Zeta",
                TeamRole::Lead,
                None,
                AgentState::Working,
                100,
            ),
            mk_team_session(
                "s-alpha-lead",
                "alpha-lead",
                AgentKind::Agy,
                "t-alpha",
                "Alpha",
                TeamRole::Lead,
                None,
                AgentState::Working,
                200,
            ),
            mk_team_session(
                "s-alpha-w1",
                "alpha-w1",
                AgentKind::Codex,
                "t-alpha",
                "Alpha",
                TeamRole::Worker,
                Some("s-alpha-lead"),
                AgentState::Blocked,
                300,
            ),
            mk_session("s-solo", AgentState::Idle, false, 50, 50),
        ]);

        let tabs = state.team_tabs();
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].team_id, None);
        assert_eq!(tabs[0].label, "All");
        assert_eq!(tabs[0].total_count, 4);
        assert_eq!(tabs[0].needs_you_count, 1);

        // Teams sorted alphabetically by label.
        assert_eq!(tabs[1].team_id.as_deref(), Some("t-alpha"));
        assert_eq!(tabs[1].label, "Alpha");
        assert_eq!(tabs[1].total_count, 2);
        assert_eq!(tabs[1].needs_you_count, 1);

        assert_eq!(tabs[2].team_id.as_deref(), Some("t-zeta"));
        assert_eq!(tabs[2].label, "Zeta");
        assert_eq!(tabs[2].total_count, 1);
        assert_eq!(tabs[2].needs_you_count, 0);

        // Filtering by active_team_tab narrows filtered_sessions().
        state.layout.set_active_team_tab(Some("t-alpha".into()));
        let alpha_ids: Vec<&str> = state
            .filtered_sessions()
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(alpha_ids, vec!["s-alpha-w1", "s-alpha-lead"]);
    }

    #[test]
    fn sidebar_sections_group_by_team_with_lead_first_nested_workers_and_solo() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_team_session(
                "s-a-lead",
                "a-lead",
                AgentKind::Agy,
                "t-a",
                "Alpha",
                TeamRole::Lead,
                None,
                AgentState::Working,
                100,
            ),
            mk_team_session(
                "s-b-lead",
                "b-lead",
                AgentKind::Claude,
                "t-b",
                "Beta",
                TeamRole::Lead,
                None,
                AgentState::Working,
                110,
            ),
            mk_team_session(
                "s-b-w1",
                "b-worker-1",
                AgentKind::Codex,
                "t-b",
                "Beta",
                TeamRole::Worker,
                Some("s-b-lead"),
                AgentState::Blocked,
                200,
            ),
            mk_team_session(
                "s-b-sub",
                "b-subworker",
                AgentKind::Gemini,
                "t-b",
                "Beta",
                TeamRole::Worker,
                Some("s-b-w1"),
                AgentState::Working,
                150,
            ),
            mk_session("s-solo-1", AgentState::Idle, false, 90, 90),
        ]);

        let sections = state.sidebar_sections();
        assert_eq!(sections.len(), 3);

        // Beta has a Blocked worker, so Beta surfaces before Alpha.
        assert_eq!(sections[0].title, "Beta");
        assert_eq!(sections[0].needs_you_count, 1);
        assert_eq!(
            sections[0]
                .rows
                .iter()
                .map(|r| (r.session_id.as_str(), r.depth, r.is_lead))
                .collect::<Vec<_>>(),
            vec![
                ("s-b-lead", 0, true),
                ("s-b-w1", 1, false),
                ("s-b-sub", 2, false),
            ]
        );

        assert_eq!(sections[1].title, "Alpha");
        assert_eq!(sections[1].rows.len(), 1);
        assert!(sections[1].rows[0].is_lead);

        assert_eq!(sections[2].team_id, None);
        assert_eq!(sections[2].title, "Solo");
        assert_eq!(sections[2].rows[0].session_id, "s-solo-1");
        assert_eq!(sections[2].rows[0].depth, 0);
    }

    #[test]
    fn sidebar_dismissal_filters_rows_only_and_restores_on_explicit_focus() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_session("s-dismissed", AgentState::Blocked, false, 10, 10),
            mk_session("s-visible", AgentState::Working, false, 20, 20),
        ]);
        state.layout.dismiss_sidebar_session("s-dismissed");

        let rows: Vec<_> = state
            .sidebar_sections()
            .into_iter()
            .flat_map(|section| section.rows)
            .map(|row| row.session_id)
            .collect();
        assert_eq!(rows, vec!["s-visible"]);
        assert!(state.session_by_id("s-dismissed").is_some());

        // Explicit navigation restores the row and its attention contribution.
        state.layout.restore_sidebar_session("s-dismissed");
        let sections = state.sidebar_sections();
        assert_eq!(sections[0].needs_you_count, 1);
        assert_eq!(sections[0].rows.len(), 2);
    }

    #[test]
    fn needs_you_queue_sorts_oldest_waiting_first_with_choices_and_inferred_flag() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        let mut s_newer = mk_session("s-new", AgentState::Blocked, false, 5_000, 1_000);
        s_newer.status.attention = Some(AttentionInfo {
            reason: Some("Approve deploy?".into()),
            choices: vec!["y".into(), "n".into()],
            since_ms: 4_000,
            inferred: false,
        });

        let mut s_older = mk_session("s-old", AgentState::Blocked, false, 6_000, 1_000);
        s_older.status.attention = Some(AttentionInfo {
            reason: Some("Continue? [Y/n]".into()),
            choices: vec!["Y".into(), "n".into()],
            since_ms: 2_000,
            inferred: true,
        });

        let s_exited_blocked = mk_session("s-dead", AgentState::Blocked, true, 1_000, 500);
        state.apply_sessions(vec![s_newer, s_older, s_exited_blocked]);

        let queue = state.needs_you_queue();
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].session_id, "s-old");
        assert!(queue[0].inferred);
        assert_eq!(queue[0].reason, "Continue? [Y/n]");
        assert_eq!(queue[0].choices, vec!["Y", "n"]);

        assert_eq!(queue[1].session_id, "s-new");
        assert!(!queue[1].inferred);
        assert_eq!(queue[1].choices, vec!["y", "n"]);

        assert_eq!(
            state.active_needs_you_item().map(|i| i.session_id),
            Some("s-old".to_owned())
        );
        state.cycle_needs_you_selection();
        assert_eq!(
            state.active_needs_you_item().map(|i| i.session_id),
            Some("s-new".to_owned())
        );

        assert_eq!(format_wait_duration(10_000, 25_000), "15s");
        assert_eq!(format_wait_duration(10_000, 145_000), "2m 15s");
        assert_eq!(format_wait_duration(0, 3_900_000), "1h 05m");
    }

    #[test]
    fn inspector_view_model_synthesizes_native_resume_and_fallback() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        let mut with_hash = mk_team_session(
            "s-claude",
            "reviewer",
            AgentKind::Claude,
            "t-core",
            "Core",
            TeamRole::Worker,
            Some("s-lead"),
            AgentState::Working,
            1_000,
        );
        with_hash.meta.agent_session_hash = Some("sess-abc-123".into());
        with_hash.meta.worktree_path = Some("/repo/.worktrees/f20".into());

        let without_hash = mk_session("s-shell", AgentState::Idle, false, 500, 500);

        state.apply_sessions(vec![with_hash, without_hash]);
        state
            .layout
            .assign_session_to_focused(Some("s-claude".into()));
        assert_eq!(
            state.focused_session_cwd().as_deref(),
            Some("/repo/.worktrees/f20")
        );
        state.inspector_cache = Some(InspectorData {
            session_id: "s-claude".into(),
            git: Some(GitSummary {
                branch: Some("feat/f20".into()),
                dirty_count: 2,
                short_status: " M src/ui.rs\n?? notes.txt".into(),
                is_git_repo: true,
            }),
            timeline: vec![TimelineEntry {
                timestamp_ms: 1_000,
                label: "idle -> working".into(),
                detail: Some("Running checks".into()),
            }],
            persisted_hash: None,
        });

        let vm = state.inspector_view_model().expect("inspector vm");
        assert_eq!(vm.session_id, "s-claude");
        assert_eq!(vm.agent.kind, AgentKind::Claude);
        assert!(vm.has_native_resume);
        assert_eq!(vm.resume_command, "claude --resume sess-abc-123");
        assert!(vm.can_promote_lead);
        assert_eq!(
            vm.git.as_ref().and_then(|g| g.branch.as_deref()),
            Some("feat/f20")
        );
        assert_eq!(vm.timeline.len(), 1);

        // Without hash falls back to original command.
        state
            .layout
            .assign_session_to_focused(Some("s-shell".into()));
        assert_eq!(state.focused_session_cwd().as_deref(), Some("/tmp"));
        let vm2 = state.inspector_view_model().expect("shell inspector vm");
        assert!(!vm2.has_native_resume);
        assert_eq!(vm2.resume_command, "zsh");
        assert!(!vm2.can_promote_lead);
        assert!(vm2.git.is_none());
    }

    #[test]
    fn history_drawer_filters_sessions_and_teams_deterministically() {
        let registry = AgentRegistry::builtin();
        let mut drawer = HistoryDrawerState::default();
        drawer.open_drawer();
        assert!(drawer.open);
        assert!(drawer.search_focused);

        let rec1 = SessionRecord {
            schema_version: SESSION_RECORD_SCHEMA_VERSION,
            id: SessionId::new("s-old"),
            address: None,
            name: Some("api-worker".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["claude".into()],
            cwd: "/workspace/api".into(),
            daemon_pid: None,
            created_at_ms: 100,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 200,
            },
            status: AgentStatus::default(),
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("t-1".into()),
                team_name: Some("Backend".into()),
                role: TeamRole::Worker,
                agent_session_hash: Some("hash-111111".into()),
                ..SessionMeta::default()
            },
            last_resume_command: Some(vec![
                "claude".into(),
                "--resume".into(),
                "hash-111111".into(),
            ]),
            removed_at_ms: None,
            auto_title: None,
            events: Vec::new(),
            dropped_events: 0,
        };
        let rec2 = SessionRecord {
            schema_version: SESSION_RECORD_SCHEMA_VERSION,
            id: SessionId::new("s-new"),
            address: None,
            name: Some("ui-lead".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["codex".into()],
            cwd: "/workspace/web".into(),
            daemon_pid: None,
            created_at_ms: 500,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 600,
            },
            status: AgentStatus::default(),
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Codex),
                team_id: Some("t-2".into()),
                team_name: Some("Frontend".into()),
                role: TeamRole::Lead,
                ..SessionMeta::default()
            },
            last_resume_command: None,
            removed_at_ms: None,
            auto_title: None,
            events: Vec::new(),
            dropped_events: 0,
        };

        let team1 = TeamRecord {
            schema_version: 1,
            team_id: "t-1".into(),
            name: "Backend".into(),
            lead_session_id: None,
            member_session_ids: vec![SessionId::new("s-old")],
            cwd: "/workspace/api".into(),
            created_at_ms: 100,
            archived_at_ms: None,
            notes: Some("API migration".into()),
        };
        let team2 = TeamRecord {
            schema_version: 1,
            team_id: "t-2".into(),
            name: "Frontend".into(),
            lead_session_id: Some(SessionId::new("s-new")),
            member_session_ids: vec![SessionId::new("s-new")],
            cwd: "/workspace/web".into(),
            created_at_ms: 500,
            archived_at_ms: None,
            notes: None,
        };

        drawer.apply_loaded(vec![rec1, rec2], vec![team1, team2]);
        // Newest-first order.
        let all_ids: Vec<&str> = drawer
            .filtered_sessions(&registry)
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(all_ids, vec!["s-new", "s-old"]);

        drawer.push_str("hash-111");
        let matched: Vec<&str> = drawer
            .filtered_sessions(&registry)
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(matched, vec!["s-old"]);

        drawer.clear_query();
        drawer.push_str("migration");
        let matched_teams: Vec<&str> = drawer
            .filtered_teams()
            .into_iter()
            .map(|t| t.team_id.as_str())
            .collect();
        assert_eq!(matched_teams, vec!["t-1"]);

        drawer.close();
        assert!(!drawer.open);
        assert!(!drawer.search_focused);
    }

    #[test]
    fn history_titles_use_auto_titles_and_search_matches_them() {
        let registry = AgentRegistry::builtin();
        let mut titled =
            SessionRecord::from_spawn(&mk_session("s-1", AgentState::Done, true, 1, 1), 1);
        titled.name = None;
        titled.auto_title = Some("fix the revive bug".into());
        let mut plain =
            SessionRecord::from_spawn(&mk_session("s-2", AgentState::Done, true, 2, 2), 2);
        plain.name = None;
        let mut drawer = HistoryDrawerState::default();
        drawer.apply_loaded(vec![titled, plain], Vec::new());

        let imported =
            |rec: &SessionRecord| (rec.id.as_str() == "s-2").then(|| "from transcript".to_owned());
        let titles: Vec<String> = drawer
            .titled_sessions(&registry, imported)
            .into_iter()
            .map(|(_, title)| title)
            .collect();
        assert_eq!(titles, vec!["from transcript", "fix the revive bug"]);

        drawer.push_str("REVIVE bug");
        let matched: Vec<&str> = drawer
            .titled_sessions(&registry, imported)
            .into_iter()
            .map(|(rec, _)| rec.id.as_str())
            .collect();
        assert_eq!(matched, vec!["s-1"]);
        drawer.clear_query();
        drawer.push_str("transcript");
        assert_eq!(drawer.titled_sessions(&registry, imported).len(), 1);
        assert!(drawer.filtered_sessions(&registry).is_empty());
    }

    #[test]
    fn filter_tabs_select_expected_subsets() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_session("s-blocked", AgentState::Blocked, false, 10, 10),
            mk_session("s-error", AgentState::Error, false, 20, 20),
            mk_session("s-work", AgentState::Working, false, 30, 30),
            mk_session("s-exit", AgentState::Done, true, 40, 40),
        ]);

        state.layout.filter = SessionFilter::All;
        assert_eq!(state.filtered_sessions().len(), 4);

        state.layout.filter = SessionFilter::Attention;
        let attn: Vec<&str> = state
            .filtered_sessions()
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(attn, vec!["s-blocked", "s-error"]);

        state.layout.filter = SessionFilter::Running;
        assert_eq!(state.filtered_sessions().len(), 3);

        state.layout.filter = SessionFilter::Exited;
        let exited: Vec<&str> = state
            .filtered_sessions()
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(exited, vec!["s-exit"]);
    }

    #[test]
    fn daemon_events_update_state_and_clear_removed_pane_bindings() {
        use crate::layout::SplitAxis;

        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        let p1 = state.layout.focused_pane_id();
        let p2 = state.layout.split_focused(SplitAxis::Horizontal);

        let s1 = mk_session("s-1", AgentState::Idle, false, 100, 100);
        let s2 = mk_session("s-2", AgentState::Working, false, 150, 150);

        state.apply_event(&DaemonEvent::SessionSpawned {
            session: s1,
            timestamp_ms: 100,
        });
        state.apply_event(&DaemonEvent::SessionSpawned {
            session: s2,
            timestamp_ms: 150,
        });

        state.layout.assign_session_to_pane(p1, Some("s-1".into()));
        state.layout.assign_session_to_pane(p2, Some("s-2".into()));

        // Status change promotes s-1 to #1 while preserving pane bindings.
        state.apply_event(&DaemonEvent::SessionStatusChanged {
            session_id: SessionId::new("s-1"),
            name: Some("name-s-1".into()),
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
        assert_eq!(state.sessions[0].id.as_str(), "s-1");
        assert_eq!(state.layout.session_for_pane(p1), Some("s-1"));
        assert_eq!(state.layout.session_for_pane(p2), Some("s-2"));

        // Exit demotes s-1 below running s-2.
        state.apply_event(&DaemonEvent::SessionExited {
            session_id: SessionId::new("s-1"),
            name: Some("name-s-1".into()),
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 300,
        });
        assert_eq!(state.sessions[0].id.as_str(), "s-2");
        assert!(state.session_by_id("s-1").unwrap().process.is_exited());

        // Removal clears p1 binding and returns [p1].
        let cleared = state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("s-1"),
            name: None,
            timestamp_ms: 400,
        });
        assert_eq!(cleared, vec![p1]);
        assert_eq!(state.layout.session_for_pane(p1), None);
        assert_eq!(state.layout.session_for_pane(p2), Some("s-2"));
        assert_eq!(state.sessions.len(), 1);
    }

    #[test]
    fn new_session_draft_editing_and_spawn_arg_parsing() {
        let mut draft = NewSessionDraft::default();
        draft.open_fresh();
        assert!(draft.open);
        assert!(!draft.focus_command);

        draft.push_str("agent-1x");
        draft.backspace();
        draft.toggle_focus();
        assert!(draft.focus_command);

        draft.push_str("claude --print");
        let (name, cmd) = draft.to_spawn_args();
        assert_eq!(name.as_deref(), Some("agent-1"));
        assert_eq!(cmd, vec!["claude".to_owned(), "--print".to_owned()]);

        draft.command = r#"sh -c "echo hello""#.to_owned();
        let (_, quoted) = draft.to_spawn_args();
        assert_eq!(
            quoted,
            vec!["sh".to_owned(), "-c".to_owned(), "echo hello".to_owned()]
        );
        assert_eq!(
            split_command_line(r#"echo 'a b' c"#),
            vec!["echo".to_owned(), "a b".to_owned(), "c".to_owned()]
        );
        assert!(split_command_line("   ").is_empty());

        draft.close();
        assert!(!draft.open);
    }

    #[test]
    fn live_pane_requires_the_wanted_session_id() {
        use crate::layout::SplitAxis;

        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        let p3 = layout.split_focused(SplitAxis::Vertical);
        layout.assign_session_to_pane(p1, Some("s-1".into()));
        layout.assign_session_to_pane(p3, Some("s-3".into()));

        let mut attached = HashMap::new();
        assert!(!note_live_pane(&mut attached, &layout, p1, "s-2"));
        assert!(!attached.contains_key(&p1));
        assert!(note_live_pane(&mut attached, &layout, p1, "s-1"));
        assert_eq!(attached.get(&p1).map(String::as_str), Some("s-1"));
        assert!(!note_live_pane(&mut attached, &layout, p2, "s-1"));
        assert!(note_live_pane(&mut attached, &layout, p3, "s-3"));
        assert_eq!(attached.get(&p3).map(String::as_str), Some("s-3"));
    }

    #[test]
    fn space_summaries_roll_up_status_without_conflating_teams() {
        use crate::layout::SplitAxis;

        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![
            mk_team_session(
                "s-lead",
                "Lead",
                AgentKind::Claude,
                "t-core",
                "Core Team",
                TeamRole::Lead,
                None,
                AgentState::Working,
                100,
            ),
            mk_team_session(
                "s-worker-blocked",
                "Worker Blocked",
                AgentKind::Codex,
                "t-core",
                "Core Team",
                TeamRole::Worker,
                Some("s-lead"),
                AgentState::Blocked,
                200,
            ),
            mk_session("s-solo-blocked", AgentState::Blocked, false, 300, 300),
            mk_session("s-exited", AgentState::Blocked, true, 400, 400),
        ]);

        // Space 1 (Default): 2 tabs, 3 panes (split with duplicate s-worker-blocked to test dedup + exited).
        let p1 = state.layout.focused_pane_id();
        state
            .layout
            .assign_session_to_pane(p1, Some("s-lead".into()));
        let p2 = state.layout.split_focused(SplitAxis::Horizontal);
        state
            .layout
            .assign_session_to_pane(p2, Some("s-worker-blocked".into()));
        let (_, p3) = state.layout.new_tab(Some("Dup & Exited".into()));
        state
            .layout
            .assign_session_to_pane(p3, Some("s-worker-blocked".into()));
        let p4 = state.layout.split_focused(SplitAxis::Vertical);
        state
            .layout
            .assign_session_to_pane(p4, Some("s-exited".into()));

        // Space 2: same cwd as Space 1's sessions, holding a Standalone session.
        let (_, p_space2) = state
            .layout
            .create_space("Debug Same Dir", None, Some("/tmp".into()));
        state
            .layout
            .assign_session_to_pane(p_space2, Some("s-solo-blocked".into()));

        // Space 3: remote machine, empty pane -> focused_session_cwd falls back to default_cwd.
        let _ = state.layout.create_space(
            "Remote GPU",
            Some("gpu-01".into()),
            Some("/srv/repo".into()),
        );
        assert_eq!(state.focused_session_cwd().as_deref(), Some("/srv/repo"));

        let summaries = state.space_summaries();
        assert_eq!(summaries.len(), 3);

        // Space 1 rollup: 2 tabs, 4 panes, 1 Needs You (deduped, exited excluded), 1 Working.
        assert_eq!(summaries[0].name, crate::layout::ALL_FOLDERS_SPACE_NAME);
        assert_eq!(summaries[0].tab_count, 2);
        assert_eq!(summaries[0].pane_count, 4);
        assert_eq!(summaries[0].needs_you_count, 1);
        assert_eq!(summaries[0].working_count, 1);
        assert!(!summaries[0].active);

        // Space 2 rollup: 1 tab, 1 pane, 1 Needs You, 0 Working.
        assert_eq!(summaries[1].name, "Debug Same Dir");
        assert_eq!(summaries[1].tab_count, 1);
        assert_eq!(summaries[1].pane_count, 1);
        assert_eq!(summaries[1].needs_you_count, 1);
        assert_eq!(summaries[1].working_count, 0);
        assert!(!summaries[1].active);

        // Space 3 rollup: active, remote machine badge, 0 Needs You, 0 Working.
        assert_eq!(summaries[2].name, "Remote GPU");
        assert_eq!(summaries[2].machine.as_deref(), Some("gpu-01"));
        assert_eq!(summaries[2].needs_you_count, 0);
        assert_eq!(summaries[2].working_count, 0);
        assert!(summaries[2].active);

        // Switching Spaces NEVER hides or merges Teams or Standalone sidebar sections!
        for space_idx in 0..3 {
            assert!(state.layout.select_space(space_idx));
            let sections = state.sidebar_sections();
            assert_eq!(sections.len(), 2, "Core Team + Solo must remain visible");
            assert_eq!(sections[0].team_id.as_deref(), Some("t-core"));
            assert_eq!(sections[1].team_id, None);
        }
    }

    #[test]
    fn session_meta_updated_event_syncs_labels_in_gui_state() {
        let mut state = AppState::default();
        let mut s = mk_session("s-1", AgentState::Idle, false, 100, 100);
        s.address = Some("t1".into());
        s.labels = std::collections::BTreeMap::from([("env".into(), "dev".into())]);
        state.apply_sessions(vec![s]);

        state.apply_event(&DaemonEvent::SessionMetaUpdated {
            session_id: SessionId::new("s-1"),
            name: None,
            meta: SessionMeta::default(),
            labels: Some(std::collections::BTreeMap::from([(
                "stage".into(),
                "qa".into(),
            )])),
            timestamp_ms: 200,
        });

        let synced = state.session_by_id("s-1").expect("session present");
        assert_eq!(synced.address.as_deref(), Some("t1"));
        assert!(!synced.labels.contains_key("env"));
        assert_eq!(synced.labels.get("stage").map(String::as_str), Some("qa"));
    }
}

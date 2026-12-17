//! Global cross-Space Agent navigation, status filtering (including subagents), unified unread
//! state machine, and reconnect-safe notification deduplication (`F30`).
//!
//! [`AttentionTracker`] is the single source of truth for unread/attention state across sidebar
//! badges, Space rollups, the Agents Panel, Prev/Next Agent navigation, and notification jumps.
//! Per-session [`AlertWatermark`] records survive daemon disconnects so replaying identical
//! `SessionList` snapshots on reconnect produces **zero** duplicate alerts and never resurrects
//! an already-read session back to unread.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use wells_protocol::{AgentState, ProcessState, SessionInfo};

use crate::layout::{PaneId, SpaceId};
use crate::state::AppState;

/// Status filter applied to the global Agent roster and Agents Panel (`F30`).
///
/// Subagents (`parent_session_id.is_some()` as well as provider-native subagents) are NEVER
/// hidden by `All`, `NeedsReply`, `Working`, or `UnreadDone`, and can also be isolated directly
/// with [`Self::SubagentsOnly`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AgentStatusFilter {
    /// Every tracked agent across all Spaces, tabs, split panes, and background/subagent jobs.
    #[default]
    All,
    /// Running agents needing human input (`Blocked` / `Needs You` or `Error`), including subagents.
    NeedsReply,
    /// Running agents actively working (`AgentState::Working`), including subagents.
    Working,
    /// Agents that finished in the background (`UnreadReason::BackgroundDone`), including subagents.
    UnreadDone,
    /// Only subagents (`parent_session_id.is_some()` or provider-native subagents).
    SubagentsOnly,
}

impl AgentStatusFilter {
    /// Ordered list of all status filters shown in the Agents Panel toolbar.
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::NeedsReply,
        Self::Working,
        Self::UnreadDone,
        Self::SubagentsOnly,
    ];

    /// Short human-readable filter pill label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::NeedsReply => "Needs Reply",
            Self::Working => "Working",
            Self::UnreadDone => "Unread Done",
            Self::SubagentsOnly => "Subagents",
        }
    }

    /// Stable UI element selector ID used by hit targets and GPUI regression tests.
    #[must_use]
    pub const fn selector_id(self) -> &'static str {
        match self {
            Self::All => "agents-filter-all",
            Self::NeedsReply => "agents-filter-needs-you",
            Self::Working => "agents-filter-working",
            Self::UnreadDone => "agents-filter-unread-done",
            Self::SubagentsOnly => "agents-filter-subagents",
        }
    }

    /// Advances to the next filter pill (wrapping around) for `Tab` cycling.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::NeedsReply,
            Self::NeedsReply => Self::Working,
            Self::Working => Self::UnreadDone,
            Self::UnreadDone => Self::SubagentsOnly,
            Self::SubagentsOnly => Self::All,
        }
    }

    /// Steps to the previous filter pill (wrapping around) for `Shift+Tab` cycling.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::SubagentsOnly,
            Self::NeedsReply => Self::All,
            Self::Working => Self::NeedsReply,
            Self::UnreadDone => Self::Working,
            Self::SubagentsOnly => Self::UnreadDone,
        }
    }
}

/// Where a global agent currently lives in the workspace layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentLocation {
    /// Mounted in a concrete pane inside a Space and Tab.
    Mounted {
        space_id: SpaceId,
        space_index: usize,
        space_name: String,
        tab_index: usize,
        pane_id: PaneId,
    },
    /// Running or completed in the background (not mounted in any pane).
    Background {
        /// `true` when explicitly shelved via F29 session parking.
        parked: bool,
    },
}

impl AgentLocation {
    /// Returns `true` when mounted inside any Space/Tab/Pane.
    #[must_use]
    pub const fn is_mounted(&self) -> bool {
        matches!(self, Self::Mounted { .. })
    }

    /// Returns the owning Space ID if mounted.
    #[must_use]
    pub fn space_id(&self) -> Option<&SpaceId> {
        match self {
            Self::Mounted { space_id, .. } => Some(space_id),
            Self::Background { .. } => None,
        }
    }

    /// Returns the mounted [`PaneId`], if any.
    #[must_use]
    pub const fn pane_id(&self) -> Option<PaneId> {
        match self {
            Self::Mounted { pane_id, .. } => Some(*pane_id),
            Self::Background { .. } => None,
        }
    }

    /// Concise location label for Agents Panel metadata rows.
    #[must_use]
    pub fn display_label(&self) -> String {
        match self {
            Self::Mounted {
                space_name,
                tab_index,
                ..
            } => format!("{space_name} · Tab {}", tab_index + 1),
            Self::Background { parked: true } => "Parked".to_owned(),
            Self::Background { parked: false } => "Background".to_owned(),
        }
    }
}

/// Why a session is currently marked unread in [`AttentionTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnreadReason {
    /// Session entered `Blocked` (`Needs You`) or `Error` while unfocused and awaits input.
    NeedsReply,
    /// Session transitioned from `Working` to `Done` / `Idle` / `Exited` while unfocused.
    BackgroundDone,
}

/// Deduplication watermark identifying a specific alertable session transition.
///
/// Survives daemon disconnect/reconnect cycles so replaying an identical `SessionList` snapshot
/// neither re-fires desktop notifications/sounds nor flips an already-read session back to unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlertWatermark {
    pub state: AgentState,
    pub status_updated_at_ms: u64,
    pub exited_at_ms: Option<u64>,
}

/// Computes the canonical [`AlertWatermark`] for a [`SessionInfo`] snapshot.
#[must_use]
pub fn watermark_for_session(session: &SessionInfo) -> AlertWatermark {
    let exited_at_ms = match session.process {
        ProcessState::Exited { exited_at_ms, .. } => Some(exited_at_ms),
        ProcessState::Starting | ProcessState::Running { .. } => None,
    };
    AlertWatermark {
        state: session.status.state,
        status_updated_at_ms: session.status.updated_at_ms,
        exited_at_ms,
    }
}

/// A newly detected, deduplicated attention transition that should be evaluated for desktop
/// notification / alert sound dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionAlert {
    pub session_id: String,
    pub session_name: String,
    pub state: AgentState,
    pub reason: UnreadReason,
    pub body: String,
    pub watermark: AlertWatermark,
}

/// Unified unread state machine and reconnect-safe alert deduplicator (`F30`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttentionTracker {
    unread: HashMap<String, UnreadReason>,
    observed: HashMap<String, AlertWatermark>,
    alerted_watermarks: HashMap<String, AlertWatermark>,
    read_watermarks: HashMap<String, AlertWatermark>,
    disconnected: bool,
    initialized: bool,
}

impl AttentionTracker {
    /// Records a daemon disconnect while preserving all unread states and alert/read watermarks
    /// so the subsequent reconnect snapshot is deduplicated cleanly.
    pub fn on_disconnected(&mut self) {
        self.disconnected = true;
    }

    /// Returns `true` if a disconnect has been recorded and a reconnect snapshot is pending.
    #[must_use]
    pub const fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    /// Returns the active [`UnreadReason`] for `session_id`, if any.
    #[must_use]
    pub fn unread_reason(&self, session_id: &str) -> Option<UnreadReason> {
        self.unread.get(session_id).copied()
    }

    /// Returns `true` when `session_id` has an active unread badge (`NeedsReply` or `BackgroundDone`).
    #[must_use]
    pub fn is_unread(&self, session_id: &str) -> bool {
        self.unread.contains_key(session_id)
    }

    /// Total number of sessions with any active unread marker.
    #[must_use]
    pub fn unread_count(&self) -> usize {
        self.unread.len()
    }

    /// Number of sessions currently marked [`UnreadReason::BackgroundDone`].
    #[must_use]
    pub fn unread_done_count(&self) -> usize {
        self.unread
            .values()
            .filter(|&&reason| reason == UnreadReason::BackgroundDone)
            .count()
    }

    /// Number of sessions currently marked [`UnreadReason::NeedsReply`].
    #[must_use]
    pub fn needs_reply_unread_count(&self) -> usize {
        self.unread
            .values()
            .filter(|&&reason| reason == UnreadReason::NeedsReply)
            .count()
    }

    /// Counts distinct unread sessions (any reason) among `session_ids`.
    #[must_use]
    pub fn unread_count_for<'a>(&self, session_ids: impl IntoIterator<Item = &'a str>) -> usize {
        let mut seen = HashSet::new();
        let mut count = 0usize;
        for sid in session_ids {
            if seen.insert(sid) && self.unread.contains_key(sid) {
                count += 1;
            }
        }
        count
    }

    /// Counts distinct sessions marked [`UnreadReason::BackgroundDone`] among `session_ids`.
    #[must_use]
    pub fn unread_done_count_for<'a>(
        &self,
        session_ids: impl IntoIterator<Item = &'a str>,
    ) -> usize {
        let mut seen = HashSet::new();
        let mut count = 0usize;
        for sid in session_ids {
            if seen.insert(sid) && self.unread.get(sid) == Some(&UnreadReason::BackgroundDone) {
                count += 1;
            }
        }
        count
    }

    /// Returns the last alerted [`AlertWatermark`] recorded for `session_id`, if any.
    #[must_use]
    pub fn alerted_watermark(&self, session_id: &str) -> Option<AlertWatermark> {
        self.alerted_watermarks.get(session_id).copied()
    }

    /// Marks `session_id` as read consistently, clearing any unread flag and recording the
    /// session's current watermark so a subsequent daemon reconnect cannot resurrect it as unread
    /// or re-trigger desktop notifications for the same transition.
    pub fn mark_read(&mut self, session_id: &str, session: Option<&SessionInfo>) -> bool {
        let was_unread = self.unread.remove(session_id).is_some();
        let wm = session
            .map(watermark_for_session)
            .or_else(|| self.observed.get(session_id).copied());
        if let Some(wm) = wm {
            self.observed.insert(session_id.to_owned(), wm);
            self.read_watermarks.insert(session_id.to_owned(), wm);
            self.alerted_watermarks.insert(session_id.to_owned(), wm);
        }
        was_unread
    }

    /// Removes all tracking entries for a session that was explicitly deleted on the daemon.
    pub fn on_session_removed(&mut self, session_id: &str) {
        self.unread.remove(session_id);
        self.observed.remove(session_id);
        self.alerted_watermarks.remove(session_id);
        self.read_watermarks.remove(session_id);
    }

    /// Reconciles a full `SessionList` snapshot (on initial connect, manual refresh, or reconnect
    /// after disconnect) against tracked watermarks.
    ///
    /// Guarantees:
    /// - Replaying the same `(state, status.updated_at_ms, exited_at_ms)` snapshot after reconnect
    ///   produces **0** duplicate [`AttentionAlert`]s and **never** flips an already-read session
    ///   back to unread.
    /// - A genuinely **new** transition (new watermark) that happened while disconnected updates
    ///   unread state and emits a single [`AttentionAlert`].
    pub fn reconcile_sessions(
        &mut self,
        sessions: &[SessionInfo],
        focused_session_id: Option<&str>,
    ) -> Vec<AttentionAlert> {
        let was_initialized = self.initialized;
        let was_disconnected = self.disconnected;
        self.initialized = true;
        self.disconnected = false;

        let mut alerts = Vec::new();
        let live_ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();

        // Remove unread flags for sessions no longer in the live snapshot.
        self.unread.retain(|sid, _| live_ids.contains(sid.as_str()));
        // Keep watermarks across transient empty snapshots during reconnect; prune removed IDs
        // once a non-empty snapshot confirms the live set.
        if !sessions.is_empty() && !was_disconnected {
            self.observed
                .retain(|sid, _| live_ids.contains(sid.as_str()));
            self.alerted_watermarks
                .retain(|sid, _| live_ids.contains(sid.as_str()));
            self.read_watermarks
                .retain(|sid, _| live_ids.contains(sid.as_str()));
        }

        for session in sessions {
            let sid = session.id.as_str();
            let wm = watermark_for_session(session);
            let prev_wm = self.observed.get(sid).copied();
            let is_focused = focused_session_id == Some(sid);
            let already_alerted = self.alerted_watermarks.get(sid) == Some(&wm);
            let already_read = self.read_watermarks.get(sid) == Some(&wm);
            let running = !session.process.is_exited();

            if already_alerted || already_read {
                if is_focused {
                    self.unread.remove(sid);
                    self.read_watermarks.insert(sid.to_owned(), wm);
                } else if (running && session.status.state == AgentState::Working)
                    || (!running && self.unread.get(sid) == Some(&UnreadReason::NeedsReply))
                {
                    self.unread.remove(sid);
                }
                self.observed.insert(sid.to_owned(), wm);
                continue;
            }

            if running
                && matches!(
                    session.status.state,
                    AgentState::Blocked | AgentState::Error
                )
            {
                self.alerted_watermarks.insert(sid.to_owned(), wm);
                if is_focused {
                    self.unread.remove(sid);
                    self.read_watermarks.insert(sid.to_owned(), wm);
                } else {
                    self.unread.insert(sid.to_owned(), UnreadReason::NeedsReply);
                }
                if was_initialized {
                    alerts.push(build_alert(
                        session,
                        session.status.state,
                        UnreadReason::NeedsReply,
                        wm,
                    ));
                }
            } else if prev_wm
                .is_some_and(|p| p.state == AgentState::Working && p.exited_at_ms.is_none())
                && (!running || matches!(session.status.state, AgentState::Done | AgentState::Idle))
            {
                self.alerted_watermarks.insert(sid.to_owned(), wm);
                if is_focused {
                    self.unread.remove(sid);
                    self.read_watermarks.insert(sid.to_owned(), wm);
                } else {
                    self.unread
                        .insert(sid.to_owned(), UnreadReason::BackgroundDone);
                }
                if was_initialized {
                    let alert_state = if !running {
                        AgentState::Done
                    } else {
                        session.status.state
                    };
                    if alert_state == AgentState::Done {
                        alerts.push(build_alert(
                            session,
                            alert_state,
                            UnreadReason::BackgroundDone,
                            wm,
                        ));
                    }
                }
            } else if (running && session.status.state == AgentState::Working)
                || (!running && self.unread.get(sid) == Some(&UnreadReason::NeedsReply))
            {
                self.unread.remove(sid);
            }

            self.observed.insert(sid.to_owned(), wm);
        }

        alerts
    }

    /// Processes an incremental `SessionStatusChanged` transition, updating unread state and
    /// returning a deduplicated [`AttentionAlert`] when warranted.
    pub fn on_status_changed(
        &mut self,
        session: &SessionInfo,
        previous_state: AgentState,
        focused_session_id: Option<&str>,
    ) -> Option<AttentionAlert> {
        let sid = session.id.as_str();
        let wm = watermark_for_session(session);
        let is_focused = focused_session_id == Some(sid);
        let running = !session.process.is_exited();

        if self.alerted_watermarks.get(sid) == Some(&wm)
            || self.read_watermarks.get(sid) == Some(&wm)
        {
            self.observed.insert(sid.to_owned(), wm);
            return None;
        }

        self.observed.insert(sid.to_owned(), wm);

        if running
            && matches!(
                session.status.state,
                AgentState::Blocked | AgentState::Error
            )
        {
            self.alerted_watermarks.insert(sid.to_owned(), wm);
            if is_focused {
                self.unread.remove(sid);
                self.read_watermarks.insert(sid.to_owned(), wm);
            } else {
                self.unread.insert(sid.to_owned(), UnreadReason::NeedsReply);
            }
            return Some(build_alert(
                session,
                session.status.state,
                UnreadReason::NeedsReply,
                wm,
            ));
        }

        if previous_state == AgentState::Working
            && matches!(session.status.state, AgentState::Done | AgentState::Idle)
        {
            self.alerted_watermarks.insert(sid.to_owned(), wm);
            if is_focused {
                self.unread.remove(sid);
                self.read_watermarks.insert(sid.to_owned(), wm);
            } else {
                self.unread
                    .insert(sid.to_owned(), UnreadReason::BackgroundDone);
            }
            if session.status.state == AgentState::Done {
                return Some(build_alert(
                    session,
                    AgentState::Done,
                    UnreadReason::BackgroundDone,
                    wm,
                ));
            }
            return None;
        }

        if running && session.status.state == AgentState::Working {
            self.unread.remove(sid);
        }

        None
    }

    /// Processes an incremental `SessionExited` event. If the session was `Working` and not
    /// currently focused, marks it [`UnreadReason::BackgroundDone`] and emits a deduplicated alert.
    pub fn on_session_exited(
        &mut self,
        session: &SessionInfo,
        previous_state: AgentState,
        focused_session_id: Option<&str>,
    ) -> Option<AttentionAlert> {
        let sid = session.id.as_str();
        let wm = watermark_for_session(session);
        let is_focused = focused_session_id == Some(sid);

        if self.alerted_watermarks.get(sid) == Some(&wm)
            || self.read_watermarks.get(sid) == Some(&wm)
        {
            self.observed.insert(sid.to_owned(), wm);
            return None;
        }

        self.observed.insert(sid.to_owned(), wm);

        if previous_state == AgentState::Working {
            self.alerted_watermarks.insert(sid.to_owned(), wm);
            if is_focused {
                self.unread.remove(sid);
                self.read_watermarks.insert(sid.to_owned(), wm);
                return None;
            }
            self.unread
                .insert(sid.to_owned(), UnreadReason::BackgroundDone);
            return Some(build_alert(
                session,
                AgentState::Done,
                UnreadReason::BackgroundDone,
                wm,
            ));
        }

        if self.unread.get(sid) == Some(&UnreadReason::NeedsReply) {
            self.unread.remove(sid);
        }

        None
    }
}

fn build_alert(
    session: &SessionInfo,
    state: AgentState,
    reason: UnreadReason,
    watermark: AlertWatermark,
) -> AttentionAlert {
    let session_name = session_display_name(session);
    let body = session
        .status
        .attention
        .as_ref()
        .and_then(|att| att.reason.clone())
        .or_else(|| session.status.message.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match reason {
            UnreadReason::NeedsReply => format!("Status changed to {state:?}"),
            UnreadReason::BackgroundDone => "Completed in background".to_owned(),
        });
    AttentionAlert {
        session_id: session.id.as_str().to_owned(),
        session_name,
        state,
        reason,
        body,
        watermark,
    }
}

fn session_display_name(session: &SessionInfo) -> String {
    session
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| session.address.clone())
        .unwrap_or_else(|| session.id.as_str().chars().take(8).collect())
}

/// Deterministic entry in the cross-Space global Agent roster (`F30`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalAgentEntry {
    pub session_id: String,
    pub display_name: String,
    pub address: Option<String>,
    pub team_id: Option<String>,
    pub team_name: Option<String>,
    pub parent_session_id: Option<String>,
    /// `true` when this session was spawned as a child/subagent (`parent_session_id.is_some()`).
    pub is_subagent: bool,
    pub state: AgentState,
    pub running: bool,
    pub unread: Option<UnreadReason>,
    pub location: AgentLocation,
    pub reason: Option<String>,
    pub wait_since_ms: Option<u64>,
}

impl GlobalAgentEntry {
    /// Returns `true` when this entry requires a human reply (`Blocked` or `Error` while running).
    #[must_use]
    pub const fn needs_reply(&self) -> bool {
        self.running && matches!(self.state, AgentState::Blocked | AgentState::Error)
    }

    /// Returns `true` when this entry is actively working.
    #[must_use]
    pub const fn is_working(&self) -> bool {
        self.running && matches!(self.state, AgentState::Working)
    }

    /// Returns `true` when this entry has unread background completion output.
    #[must_use]
    pub const fn is_unread_done(&self) -> bool {
        matches!(self.unread, Some(UnreadReason::BackgroundDone))
    }

    /// Returns `true` when this entry needs user attention (either `NeedsReply` or `UnreadDone`).
    #[must_use]
    pub const fn needs_attention(&self) -> bool {
        self.needs_reply() || self.is_unread_done()
    }

    /// Evaluates whether this entry matches `filter`.
    ///
    /// Subagents (`self.is_subagent == true`) match `All`, `NeedsReply`, `Working`, `UnreadDone`,
    /// and `SubagentsOnly` seamlessly — never filtered out by parent/child status.
    #[must_use]
    pub const fn matches_filter(&self, filter: AgentStatusFilter) -> bool {
        match filter {
            AgentStatusFilter::All => true,
            AgentStatusFilter::NeedsReply => {
                self.needs_reply() || matches!(self.unread, Some(UnreadReason::NeedsReply))
            }
            AgentStatusFilter::Working => self.is_working(),
            AgentStatusFilter::UnreadDone => self.is_unread_done(),
            AgentStatusFilter::SubagentsOnly => self.is_subagent,
        }
    }
}

/// Collects every tracked session across ALL Spaces, tabs, split panes, background/parked jobs,
/// and child subagents in deterministic order:
///
/// 1. Walk Spaces (`0..spaces.len()`) -> Tabs (`0..tabs.len()`) -> Split Panes (left-to-right /
///    top-to-bottom), emitting each mounted session once followed immediately by any unpaned
///    child subagents nested under it (DFS).
/// 2. Append any remaining unpaned sessions (in `state.sessions` urgency order), keeping each
///    unpaned parent's subagents grouped immediately after it so zero sessions are ever dropped.
#[must_use]
pub fn collect_global_agents(
    state: &AppState,
    tracker: &AttentionTracker,
) -> Vec<GlobalAgentEntry> {
    let session_map: HashMap<&str, &SessionInfo> =
        state.sessions.iter().map(|s| (s.id.as_str(), s)).collect();
    let mounted = state.layout.mounted_session_ids();

    // Map parent_session_id -> unpaned child subagents sorted deterministically.
    let mut unpaned_children: HashMap<&str, Vec<&SessionInfo>> = HashMap::new();
    for session in &state.sessions {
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
                .push(session);
        }
    }
    for children in unpaned_children.values_mut() {
        children.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    let mut entries = Vec::with_capacity(state.sessions.len());
    let mut emitted: HashSet<&str> = HashSet::with_capacity(state.sessions.len());

    #[allow(clippy::too_many_arguments)]
    fn emit_unpaned_descendants<'a>(
        parent_id: &str,
        state: &'a AppState,
        tracker: &AttentionTracker,
        unpaned_children: &HashMap<&'a str, Vec<&'a SessionInfo>>,
        emitted: &mut HashSet<&'a str>,
        entries: &mut Vec<GlobalAgentEntry>,
    ) {
        let Some(children) = unpaned_children.get(parent_id) else {
            return;
        };
        for &child in children {
            let cid = child.id.as_str();
            if !emitted.insert(cid) {
                continue;
            }
            let parked = state.layout.is_session_parked(cid);
            entries.push(build_global_entry(
                child,
                state,
                tracker,
                AgentLocation::Background { parked },
            ));
            emit_unpaned_descendants(cid, state, tracker, unpaned_children, emitted, entries);
        }
    }

    // 1. Mounted sessions in Space -> Tab -> Pane traversal order (+ their unpaned subagents).
    for (space_index, space) in state.layout.spaces.iter().enumerate() {
        for (tab_index, tab) in space.tabs.iter().enumerate() {
            for pane_id in tab.root.pane_ids() {
                let Some(sid) = tab.root.session_for_pane(pane_id) else {
                    continue;
                };
                let Some(&session) = session_map.get(sid) else {
                    continue;
                };
                let canonical_sid = session.id.as_str();
                if !emitted.insert(canonical_sid) {
                    continue;
                }
                entries.push(build_global_entry(
                    session,
                    state,
                    tracker,
                    AgentLocation::Mounted {
                        space_id: space.id.clone(),
                        space_index,
                        space_name: space.name.clone(),
                        tab_index,
                        pane_id,
                    },
                ));
                emit_unpaned_descendants(
                    canonical_sid,
                    state,
                    tracker,
                    &unpaned_children,
                    &mut emitted,
                    &mut entries,
                );
            }
        }
    }

    // 2. Remaining unpaned root sessions (and their unpaned subagents).
    for session in &state.sessions {
        let sid = session.id.as_str();
        if emitted.contains(sid) {
            continue;
        }
        let has_unemitted_parent = session.meta.parent_session_id.as_ref().is_some_and(|p| {
            p.as_str() != sid
                && session_map.contains_key(p.as_str())
                && !emitted.contains(p.as_str())
        });
        if has_unemitted_parent {
            continue;
        }
        emitted.insert(sid);
        let parked = state.layout.is_session_parked(sid);
        entries.push(build_global_entry(
            session,
            state,
            tracker,
            AgentLocation::Background { parked },
        ));
        emit_unpaned_descendants(
            sid,
            state,
            tracker,
            &unpaned_children,
            &mut emitted,
            &mut entries,
        );
    }

    // 3. Final pass guarantees even cyclic parent metadata never drops a session.
    for session in &state.sessions {
        let sid = session.id.as_str();
        if emitted.insert(sid) {
            let parked = state.layout.is_session_parked(sid);
            entries.push(build_global_entry(
                session,
                state,
                tracker,
                AgentLocation::Background { parked },
            ));
        }
    }

    entries
}

fn build_global_entry(
    session: &SessionInfo,
    state: &AppState,
    tracker: &AttentionTracker,
    location: AgentLocation,
) -> GlobalAgentEntry {
    let sid = session.id.as_str();
    let running = !session.process.is_exited();
    let team_name = session.meta.team_name.clone().or_else(|| {
        session.meta.team_id.as_ref().and_then(|tid| {
            state
                .history
                .teams
                .iter()
                .find(|t| &t.team_id == tid)
                .map(|t| t.name.clone())
        })
    });
    let attention = session.status.attention.as_ref();
    let reason = attention
        .and_then(|a| a.reason.clone())
        .or_else(|| session.status.message.clone())
        .filter(|s| !s.trim().is_empty());
    let wait_since_ms = if running
        && matches!(
            session.status.state,
            AgentState::Blocked | AgentState::Error
        ) {
        Some(
            attention
                .map(|a| a.since_ms)
                .unwrap_or(session.status.updated_at_ms),
        )
    } else {
        None
    };

    GlobalAgentEntry {
        session_id: sid.to_owned(),
        display_name: session_display_name(session),
        address: session.address.clone(),
        team_id: session.meta.team_id.clone(),
        team_name,
        parent_session_id: session
            .meta
            .parent_session_id
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        is_subagent: session.meta.parent_session_id.is_some(),
        state: session.status.state,
        running,
        unread: tracker.unread_reason(sid),
        location,
        reason,
        wait_since_ms,
    }
}

/// Counts how many entries in `roster` match `filter`.
#[must_use]
pub fn count_matching_agents(roster: &[GlobalAgentEntry], filter: AgentStatusFilter) -> usize {
    roster
        .iter()
        .filter(|entry| entry.matches_filter(filter))
        .count()
}

/// Computes the next (when `delta > 0`) or previous (when `delta < 0`) agent across ALL Spaces
/// matching `filter`, wrapping cleanly around both ends of the filtered roster.
#[must_use]
pub fn next_agent_in_roster(
    roster: &[GlobalAgentEntry],
    current_session_id: Option<&str>,
    delta: isize,
    filter: AgentStatusFilter,
) -> Option<GlobalAgentEntry> {
    let filtered: Vec<&GlobalAgentEntry> = roster
        .iter()
        .filter(|entry| entry.matches_filter(filter))
        .collect();
    if filtered.is_empty() {
        return None;
    }
    let step = if delta == 0 { 1 } else { delta };
    let current_idx = current_session_id.and_then(|current| {
        filtered
            .iter()
            .position(|entry| entry.session_id == current)
    });
    let target_idx = match current_idx {
        Some(idx) => (idx as isize + step).rem_euclid(filtered.len() as isize) as usize,
        None if step > 0 => 0,
        None => filtered.len() - 1,
    };
    Some(filtered[target_idx].clone())
}

/// Computes the next agent needing attention (`NeedsReply` prioritized by oldest wait time first,
/// followed by `UnreadDone` background-completed agents) across ALL Spaces and subagents.
#[must_use]
pub fn next_attention_agent(
    roster: &[GlobalAgentEntry],
    current_session_id: Option<&str>,
) -> Option<GlobalAgentEntry> {
    let mut attention: Vec<&GlobalAgentEntry> = roster
        .iter()
        .filter(|entry| entry.needs_attention())
        .collect();
    if attention.is_empty() {
        return None;
    }

    attention.sort_by(|a, b| {
        let a_rank = if a.needs_reply() { 0u8 } else { 1u8 };
        let b_rank = if b.needs_reply() { 0u8 } else { 1u8 };
        a_rank
            .cmp(&b_rank)
            .then_with(|| match (a.wait_since_ms, b.wait_since_ms) {
                (Some(wa), Some(wb)) => wa.cmp(&wb),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    if let Some(current) = current_session_id
        && let Some(idx) = attention.iter().position(|e| e.session_id == current)
    {
        return Some(attention[(idx + 1) % attention.len()].clone());
    }
    Some(attention[0].clone())
}

/// Unified jump destination returned by [`resolve_agent_jump`], shared across Next/Prev Agent,
/// Next Attention Agent, Agents Panel clicks, and Notification Jumps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentJumpTarget {
    /// Mounted in a concrete pane (potentially in another Space or Tab): switch Space -> Tab -> Pane.
    FocusPane {
        space_id: SpaceId,
        space_index: usize,
        tab_index: usize,
        pane_id: PaneId,
        session_id: String,
    },
    /// Unpaned background subagent or explicitly parked session: preview in the F29 Peek panel.
    OpenPeek { session_id: String },
    /// Unpaned, unparked top-level session: mount into empty pane or new tab in workspace.
    MountInWorkspace { session_id: String },
}

/// Resolves how to navigate to `session_id` across Spaces:
/// - If mounted in ANY Space/Tab/Pane -> [`AgentJumpTarget::FocusPane`]
/// - Else if it is a background subagent (`parent_session_id.is_some()`) or parked -> [`AgentJumpTarget::OpenPeek`]
/// - Else (unpaned top-level session) -> [`AgentJumpTarget::MountInWorkspace`]
#[must_use]
pub fn resolve_agent_jump(session_id: &str, state: &AppState) -> Option<AgentJumpTarget> {
    let session = state.session_by_id(session_id)?;

    // Check active Space first so duplicate bindings prefer the current Space, then all Spaces.
    if let Some(target) =
        find_mounted_location_in_space(state, state.layout.active_space, session_id)
    {
        return Some(target);
    }
    for space_index in 0..state.layout.spaces.len() {
        if space_index == state.layout.active_space {
            continue;
        }
        if let Some(target) = find_mounted_location_in_space(state, space_index, session_id) {
            return Some(target);
        }
    }

    if session.meta.parent_session_id.is_some() || state.layout.is_session_parked(session_id) {
        Some(AgentJumpTarget::OpenPeek {
            session_id: session_id.to_owned(),
        })
    } else {
        Some(AgentJumpTarget::MountInWorkspace {
            session_id: session_id.to_owned(),
        })
    }
}

fn find_mounted_location_in_space(
    state: &AppState,
    space_index: usize,
    session_id: &str,
) -> Option<AgentJumpTarget> {
    let space = state.layout.spaces.get(space_index)?;
    for (tab_index, tab) in space.tabs.iter().enumerate() {
        if let Some(pane_id) = tab.root.find_pane_by_session(session_id) {
            return Some(AgentJumpTarget::FocusPane {
                space_id: space.id.clone(),
                space_index,
                tab_index,
                pane_id,
                session_id: session_id.to_owned(),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wells_protocol::{
        AgentKind, AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionMeta,
        TeamRole,
    };

    use super::*;
    use crate::layout::SplitAxis;

    fn mk_session(
        id: &str,
        name: &str,
        state: AgentState,
        updated_at_ms: u64,
        parent: Option<&str>,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: Some(name.to_owned()),
            labels: BTreeMap::new(),
            command: vec!["claude".to_owned()],
            cwd: "/tmp/wells-f30".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: updated_at_ms.saturating_sub(100),
            process: ProcessState::Running { pid: 1000 },
            status: AgentStatus {
                state,
                app: Some("claude".to_owned()),
                message: Some(format!("status-{id}")),
                updated_at_ms,
                attention: matches!(state, AgentState::Blocked).then(|| AttentionInfo {
                    reason: Some(format!("Approve {name}?")),
                    choices: vec!["y".to_owned(), "n".to_owned()],
                    since_ms: updated_at_ms,
                    inferred: false,
                }),
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-1".to_owned()),
                team_name: Some("Alpha".to_owned()),
                role: if parent.is_some() {
                    TeamRole::Worker
                } else {
                    TeamRole::Lead
                },
                parent_session_id: parent.map(SessionId::new),
                ..SessionMeta::default()
            },
        }
    }

    #[test]
    fn f30_cross_space_roster_orders_spaces_panes_and_includes_background_subagents() {
        let mut state = AppState::default();
        let p_s1 = state.layout.focused_pane_id();
        let p_s1_split = state.layout.split_focused(SplitAxis::Horizontal);
        let (_space2, p_s2) =
            state
                .layout
                .create_space("Backend".to_owned(), None, Some("/tmp/be".to_owned()));
        let _ = state.layout.select_space(0);

        state
            .layout
            .assign_session_to_pane(p_s1, Some("s1-lead".into()));
        state
            .layout
            .assign_session_to_pane(p_s1_split, Some("s1-peer".into()));
        state
            .layout
            .assign_session_to_pane(p_s2, Some("s2-lead".into()));

        state.apply_sessions(vec![
            mk_session("s1-lead", "S1 Lead", AgentState::Working, 100, None),
            mk_session(
                "s1-sub",
                "S1 Subagent",
                AgentState::Blocked,
                200,
                Some("s1-lead"),
            ),
            mk_session("s1-peer", "S1 Peer", AgentState::Idle, 300, None),
            mk_session("s2-lead", "S2 Lead", AgentState::Working, 400, None),
            mk_session(
                "s2-sub",
                "S2 Subagent",
                AgentState::Working,
                500,
                Some("s2-lead"),
            ),
            mk_session("bg-solo", "BG Solo", AgentState::Idle, 600, None),
        ]);

        let roster = collect_global_agents(&state, &state.attention);
        let ids: Vec<&str> = roster.iter().map(|e| e.session_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "s1-lead", "s1-sub", "s1-peer", "s2-lead", "s2-sub", "bg-solo"
            ]
        );

        assert!(roster[0].location.is_mounted());
        assert!(!roster[1].location.is_mounted());
        assert!(roster[1].is_subagent);
        assert!(roster[3].location.is_mounted());
        assert_eq!(roster[3].location.display_label(), "Backend · Tab 1");
        assert!(roster[4].is_subagent);
        assert!(!roster[4].location.is_mounted());
    }

    #[test]
    fn f30_status_filters_include_subagents_across_all_categories() {
        let mut state = AppState::default();
        let p1 = state.layout.focused_pane_id();
        state.layout.assign_session_to_pane(p1, Some("lead".into()));

        let mut done_sub = mk_session(
            "sub-done",
            "Sub Done",
            AgentState::Working,
            100,
            Some("lead"),
        );
        let blocked_sub = mk_session(
            "sub-blocked",
            "Sub Blocked",
            AgentState::Blocked,
            150,
            Some("lead"),
        );
        let working_sub = mk_session(
            "sub-working",
            "Sub Working",
            AgentState::Working,
            200,
            Some("lead"),
        );
        let lead = mk_session("lead", "Lead", AgentState::Working, 50, None);

        state.apply_sessions(vec![lead, done_sub.clone(), blocked_sub, working_sub]);

        // Transition sub-done from Working -> Done while `lead` is focused -> BackgroundDone unread!
        done_sub.status.state = AgentState::Done;
        done_sub.status.updated_at_ms = 300;
        let alert = state
            .attention
            .on_status_changed(&done_sub, AgentState::Working, Some("lead"));
        assert!(alert.is_some());
        state.upsert_session(done_sub);

        let roster = collect_global_agents(&state, &state.attention);

        let matching = |filter: AgentStatusFilter| -> Vec<&str> {
            roster
                .iter()
                .filter(|e| e.matches_filter(filter))
                .map(|e| e.session_id.as_str())
                .collect()
        };

        assert_eq!(matching(AgentStatusFilter::All).len(), 4);
        assert_eq!(matching(AgentStatusFilter::NeedsReply), vec!["sub-blocked"]);
        assert_eq!(
            matching(AgentStatusFilter::Working),
            vec!["lead", "sub-working"]
        );
        assert_eq!(matching(AgentStatusFilter::UnreadDone), vec!["sub-done"]);
        assert_eq!(
            matching(AgentStatusFilter::SubagentsOnly),
            vec!["sub-done", "sub-blocked", "sub-working"]
        );
    }

    #[test]
    fn f30_prev_next_wraps_across_spaces_and_resolves_mounted_vs_background_subagent() {
        let mut state = AppState::default();
        let p_s1 = state.layout.focused_pane_id();
        let (_s2, p_s2) = state.layout.create_space("Space 2".to_owned(), None, None);
        let _ = state.layout.select_space(0);

        state.layout.assign_session_to_pane(p_s1, Some("a1".into()));
        state.layout.assign_session_to_pane(p_s2, Some("a2".into()));

        state.apply_sessions(vec![
            mk_session("a1", "Agent 1", AgentState::Working, 100, None),
            mk_session("a2", "Agent 2", AgentState::Blocked, 200, None),
            mk_session("sub2", "Subagent 2", AgentState::Working, 300, Some("a2")),
        ]);

        let roster = collect_global_agents(&state, &state.attention);

        // Next from a1 -> a2 (Space 2 mounted) -> sub2 (Background subagent -> OpenPeek) -> wraps to a1.
        let n1 = next_agent_in_roster(&roster, Some("a1"), 1, AgentStatusFilter::All)
            .expect("next after a1");
        assert_eq!(n1.session_id, "a2");
        assert!(matches!(
            resolve_agent_jump("a2", &state),
            Some(AgentJumpTarget::FocusPane {
                space_index: 1,
                pane_id,
                ..
            }) if pane_id == p_s2
        ));

        let n2 = next_agent_in_roster(&roster, Some("a2"), 1, AgentStatusFilter::All)
            .expect("next after a2");
        assert_eq!(n2.session_id, "sub2");
        assert_eq!(
            resolve_agent_jump("sub2", &state),
            Some(AgentJumpTarget::OpenPeek {
                session_id: "sub2".to_owned()
            })
        );

        let n3 = next_agent_in_roster(&roster, Some("sub2"), 1, AgentStatusFilter::All)
            .expect("wrap to a1");
        assert_eq!(n3.session_id, "a1");

        // Prev from a1 wraps backward to sub2.
        let p_wrap = next_agent_in_roster(&roster, Some("a1"), -1, AgentStatusFilter::All)
            .expect("prev wrap");
        assert_eq!(p_wrap.session_id, "sub2");

        // Missing target resolves safely to None.
        assert_eq!(resolve_agent_jump("nonexistent", &state), None);
    }

    #[test]
    fn f30_unread_lifecycle_focused_never_unread_unfocused_done_and_blocked_clear_on_read() {
        let mut tracker = AttentionTracker::default();
        let mut focused = mk_session("focused", "Focused", AgentState::Working, 100, None);
        let mut bg_done = mk_session("bg-done", "BG Done", AgentState::Working, 100, None);
        let mut bg_blocked = mk_session("bg-blocked", "BG Blocked", AgentState::Working, 100, None);

        // Cold boot snapshot seeds sessions without spurious alerts.
        let boot_alerts = tracker.reconcile_sessions(
            &[focused.clone(), bg_done.clone(), bg_blocked.clone()],
            Some("focused"),
        );
        assert!(boot_alerts.is_empty());
        assert_eq!(tracker.unread_count(), 0);

        // 1. Focused session transitions Working -> Done: must NOT become unread.
        focused.status.state = AgentState::Done;
        focused.status.updated_at_ms = 200;
        let _ = tracker.on_status_changed(&focused, AgentState::Working, Some("focused"));
        assert!(!tracker.is_unread("focused"));

        // 2. Unfocused session transitions Working -> Done: becomes BackgroundDone unread + alerts.
        bg_done.status.state = AgentState::Done;
        bg_done.status.updated_at_ms = 210;
        let done_alert = tracker
            .on_status_changed(&bg_done, AgentState::Working, Some("focused"))
            .expect("background done alert");
        assert_eq!(done_alert.reason, UnreadReason::BackgroundDone);
        assert_eq!(
            tracker.unread_reason("bg-done"),
            Some(UnreadReason::BackgroundDone)
        );

        // 3. Unfocused session transitions Working -> Blocked: becomes NeedsReply unread + alerts.
        bg_blocked.status.state = AgentState::Blocked;
        bg_blocked.status.updated_at_ms = 220;
        let blocked_alert = tracker
            .on_status_changed(&bg_blocked, AgentState::Working, Some("focused"))
            .expect("blocked alert");
        assert_eq!(blocked_alert.reason, UnreadReason::NeedsReply);
        assert_eq!(
            tracker.unread_reason("bg-blocked"),
            Some(UnreadReason::NeedsReply)
        );
        assert_eq!(tracker.unread_count(), 2);

        // 4. Focusing/reading bg-done clears unread consistently.
        assert!(tracker.mark_read("bg-done", Some(&bg_done)));
        assert!(!tracker.is_unread("bg-done"));
        assert_eq!(tracker.unread_count(), 1);

        // 5. Quick reply transitions bg-blocked -> Working: clears NeedsReply unread automatically.
        bg_blocked.status.state = AgentState::Working;
        bg_blocked.status.updated_at_ms = 300;
        let resume_alert =
            tracker.on_status_changed(&bg_blocked, AgentState::Blocked, Some("focused"));
        assert!(resume_alert.is_none());
        assert!(!tracker.is_unread("bg-blocked"));
        assert_eq!(tracker.unread_count(), 0);
    }

    #[test]
    fn f30_reconnect_deduplicates_identical_snapshot_and_alerts_on_genuinely_new_transition() {
        let mut tracker = AttentionTracker::default();
        let mut s_blocked = mk_session("s-blk", "Blocked Agent", AgentState::Working, 100, None);
        let mut s_done = mk_session("s-done", "Done Agent", AgentState::Working, 100, None);

        // Initial seed while focusing another session.
        tracker.reconcile_sessions(&[s_blocked.clone(), s_done.clone()], Some("other"));

        // Live transitions before disconnect.
        s_blocked.status.state = AgentState::Blocked;
        s_blocked.status.updated_at_ms = 500;
        assert!(
            tracker
                .on_status_changed(&s_blocked, AgentState::Working, Some("other"))
                .is_some()
        );

        s_done.status.state = AgentState::Done;
        s_done.status.updated_at_ms = 550;
        assert!(
            tracker
                .on_status_changed(&s_done, AgentState::Working, Some("other"))
                .is_some()
        );

        // User reads `s-done` before disconnect; `s-blk` remains unread.
        assert!(tracker.mark_read("s-done", Some(&s_done)));
        assert!(!tracker.is_unread("s-done"));
        assert_eq!(
            tracker.unread_reason("s-blk"),
            Some(UnreadReason::NeedsReply)
        );

        // Simulate disconnect -> transient empty snapshot -> reconnect with identical SessionList!
        tracker.on_disconnected();
        assert!(tracker.is_disconnected());
        let replay_alerts =
            tracker.reconcile_sessions(&[s_blocked.clone(), s_done.clone()], Some("other"));

        // ZERO duplicate alerts, and `s-done` MUST stay read (never resurrected)!
        assert!(
            replay_alerts.is_empty(),
            "reconnect replay must emit 0 duplicate alerts, got: {replay_alerts:?}"
        );
        assert!(
            !tracker.is_unread("s-done"),
            "already-read session must never flip back to unread on reconnect"
        );
        assert_eq!(
            tracker.unread_reason("s-blk"),
            Some(UnreadReason::NeedsReply),
            "still-unread session keeps its unread state across reconnect"
        );

        // Also replaying duplicate incremental event with same updated_at_ms produces 0 alerts.
        assert!(
            tracker
                .on_status_changed(&s_blocked, AgentState::Working, Some("other"))
                .is_none()
        );

        // Now a GENUINELY NEW transition happens with a higher updated_at_ms (e.g. while offline):
        tracker.on_disconnected();
        s_done.status.state = AgentState::Blocked;
        s_done.status.updated_at_ms = 900;
        let new_alerts =
            tracker.reconcile_sessions(&[s_blocked.clone(), s_done.clone()], Some("other"));
        assert_eq!(new_alerts.len(), 1);
        assert_eq!(new_alerts[0].session_id, "s-done");
        assert_eq!(new_alerts[0].reason, UnreadReason::NeedsReply);
        assert_eq!(
            tracker.unread_reason("s-done"),
            Some(UnreadReason::NeedsReply)
        );
    }

    #[test]
    fn f30_next_attention_agent_prioritizes_oldest_needs_reply_then_unread_done() {
        let mut state = AppState::default();
        let mut s_done = mk_session("done-1", "Done 1", AgentState::Working, 100, None);
        let s_blk_new = mk_session("blk-new", "Blocked New", AgentState::Blocked, 300, None);
        let s_blk_old = mk_session("blk-old", "Blocked Old", AgentState::Blocked, 150, None);
        state.apply_sessions(vec![s_done.clone(), s_blk_new, s_blk_old]);

        s_done.status.state = AgentState::Done;
        s_done.status.updated_at_ms = 400;
        let _ = state
            .attention
            .on_status_changed(&s_done, AgentState::Working, Some("other"));
        state.upsert_session(s_done);

        let roster = collect_global_agents(&state, &state.attention);
        let first = next_attention_agent(&roster, None).expect("first attention");
        assert_eq!(first.session_id, "blk-old");

        let second = next_attention_agent(&roster, Some("blk-old")).expect("second attention");
        assert_eq!(second.session_id, "blk-new");

        let third = next_attention_agent(&roster, Some("blk-new")).expect("third attention");
        assert_eq!(third.session_id, "done-1");

        let wrapped = next_attention_agent(&roster, Some("done-1")).expect("wrap to first");
        assert_eq!(wrapped.session_id, "blk-old");
    }
}

//! Recently closed tabs and panes (F55, ADR-0042): what each pane showed, a bounded stack
//! persisted in the state directory, and the per-pane restore plan.

mod history;
mod plan;
mod store;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wells_protocol::{AgentKind, SessionInfo, TeamRole};

use crate::layout::{PaneId, SpaceId, SplitNode, WorkspaceSpace, WorkspaceTab};

pub use plan::{
    PaneRestore, RestoreContext, Unavailable, UnavailableReason, fresh_command, plan_session,
    remap_tree, resolve_binary, running_copy,
};
pub use store::{
    CLOSED_TABS_FILE_NAME, CLOSED_TABS_MAX_FILE_BYTES, ClosedTabsLoad, closed_tabs_path,
    load_closed_tabs, save_closed_tabs,
};

pub const CLOSED_TABS_CAP: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedSession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    #[serde(default)]
    pub command: Vec<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    #[serde(default)]
    pub role: TeamRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_summary: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

impl ClosedSession {
    #[must_use]
    pub fn from_info(info: &SessionInfo) -> Self {
        Self {
            session_id: info.id.as_str().to_owned(),
            name: info.name.clone(),
            agent_kind: info.meta.agent_kind.clone(),
            command: info.command.clone(),
            cwd: info.cwd.clone(),
            worktree_path: info.meta.worktree_path.clone(),
            team_id: info.meta.team_id.clone(),
            team_name: info.meta.team_name.clone(),
            role: info.meta.role,
            parent_session_id: info
                .meta
                .parent_session_id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            agent_session_hash: info.meta.agent_session_hash.clone(),
            task_summary: info.meta.task_summary.clone(),
            labels: info.labels.clone(),
        }
    }

    #[must_use]
    pub fn effective_cwd(&self) -> &str {
        self.worktree_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .unwrap_or(self.cwd.as_str())
    }

    #[must_use]
    pub fn resume_hash(&self) -> Option<&str> {
        self.agent_session_hash
            .as_deref()
            .map(str::trim)
            .filter(|hash| !hash.is_empty())
    }

    #[must_use]
    pub fn label(&self) -> String {
        self.name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.session_id.chars().take(8).collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedKind {
    Tab,
    Pane,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedTab {
    pub id: u64,
    pub closed_at_ms: u64,
    pub kind: ClosedKind,
    pub space_id: SpaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub root: SplitNode,
    pub focused_pane: PaneId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoomed_pane: Option<PaneId>,
    #[serde(default)]
    pub sessions: Vec<ClosedSession>,
}

impl ClosedTab {
    #[must_use]
    pub fn session(&self, session_id: &str) -> Option<&ClosedSession> {
        self.sessions.iter().find(|s| s.session_id == session_id)
    }

    #[must_use]
    pub fn pane_count(&self) -> usize {
        self.root.pane_count()
    }

    #[must_use]
    pub fn label(&self) -> String {
        if let Some(title) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            return title.to_owned();
        }
        let names: Vec<String> = self.sessions.iter().map(ClosedSession::label).collect();
        if names.is_empty() {
            "Empty tab".to_owned()
        } else {
            names.join(", ")
        }
    }
}

#[must_use]
pub fn capture_tab<'a>(
    tab: &WorkspaceTab,
    space: &WorkspaceSpace,
    lookup: impl Fn(&str) -> Option<&'a SessionInfo>,
    closed_at_ms: u64,
) -> Option<ClosedTab> {
    let sessions = collect_sessions(&tab.root, &lookup);
    if sessions.is_empty() {
        return None;
    }
    Some(ClosedTab {
        id: 0,
        closed_at_ms,
        kind: ClosedKind::Tab,
        space_id: space.id.clone(),
        machine: space.machine.clone(),
        title: tab.title.clone(),
        root: tab.root.clone(),
        focused_pane: tab.focused_pane,
        zoomed_pane: tab.zoomed_pane,
        sessions,
    })
}

#[must_use]
pub fn capture_pane(
    pane_id: PaneId,
    session: &SessionInfo,
    space: &WorkspaceSpace,
    closed_at_ms: u64,
) -> ClosedTab {
    ClosedTab {
        id: 0,
        closed_at_ms,
        kind: ClosedKind::Pane,
        space_id: space.id.clone(),
        machine: space.machine.clone(),
        title: None,
        root: SplitNode::Leaf {
            pane_id,
            session_id: Some(session.id.as_str().to_owned()),
        },
        focused_pane: pane_id,
        zoomed_pane: None,
        sessions: vec![ClosedSession::from_info(session)],
    }
}

fn collect_sessions<'a>(
    root: &SplitNode,
    lookup: &impl Fn(&str) -> Option<&'a SessionInfo>,
) -> Vec<ClosedSession> {
    let mut out: Vec<ClosedSession> = Vec::new();
    for pane in root.pane_ids() {
        let Some(info) = root.session_for_pane(pane).and_then(lookup) else {
            continue;
        };
        if !out.iter().any(|s| s.session_id == info.id.as_str()) {
            out.push(ClosedSession::from_info(info));
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClosedTabStack {
    entries: Vec<ClosedTab>,
    next_id: u64,
}

impl ClosedTabStack {
    #[must_use]
    pub fn from_entries(mut entries: Vec<ClosedTab>, next_id: u64) -> Self {
        entries.sort_by_key(|entry| (entry.closed_at_ms, entry.id));
        let excess = entries.len().saturating_sub(CLOSED_TABS_CAP);
        entries.drain(..excess);
        let max_id = entries.iter().map(|entry| entry.id).max().unwrap_or(0);
        Self {
            entries,
            next_id: next_id.max(max_id.saturating_add(1)).max(1),
        }
    }

    #[must_use]
    pub fn entries(&self) -> &[ClosedTab] {
        &self.entries
    }

    #[must_use]
    pub fn next_id(&self) -> u64 {
        self.next_id.max(1)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn recent(&self) -> impl Iterator<Item = &ClosedTab> {
        self.entries.iter().rev()
    }

    pub fn push(&mut self, mut entry: ClosedTab) -> u64 {
        let id = self.next_id();
        self.next_id = id.saturating_add(1);
        entry.id = id;
        self.entries.push(entry);
        let excess = self.entries.len().saturating_sub(CLOSED_TABS_CAP);
        self.entries.drain(..excess);
        id
    }

    pub fn pop_latest(&mut self) -> Option<ClosedTab> {
        self.entries.pop()
    }

    pub fn take(&mut self, id: u64) -> Option<ClosedTab> {
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        Some(self.entries.remove(index))
    }
}

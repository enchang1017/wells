use std::collections::BTreeMap;

use wells_protocol::{AgentState, SessionInfo};

use crate::layout::{PaneId, SpaceId, WorkspaceSpace, WorkspaceTab};
use crate::remote::{MachineScope, SessionKey};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentPhase {
    NeedsYou,
    Working,
    Idle,
    Exited,
}

impl AgentPhase {
    #[must_use]
    pub fn of(session: &SessionInfo) -> Self {
        if session.process.is_exited() {
            return Self::Exited;
        }
        match session.status.state {
            AgentState::Blocked | AgentState::Error => Self::NeedsYou,
            AgentState::Working => Self::Working,
            AgentState::Idle | AgentState::Done => Self::Idle,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Exited => "exited",
        }
    }
}

#[must_use]
pub fn session_label(session: &SessionInfo) -> String {
    session
        .name
        .clone()
        .or_else(|| session.address.clone())
        .unwrap_or_else(|| session.id.as_str().chars().take(8).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneNode {
    pub pane: PaneId,
    pub label: String,
    pub phase: Option<AgentPhase>,
    pub focused: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabNode {
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub panes: Vec<PaneNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceNode {
    pub index: usize,
    pub id: SpaceId,
    pub name: String,
    pub machine: Option<String>,
    pub machine_state: Option<String>,
    pub active: bool,
    pub tabs: Vec<TabNode>,
}

impl SpaceNode {
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.tabs
            .iter()
            .flat_map(|tab| &tab.panes)
            .filter(|pane| pane.phase.is_some())
            .count()
    }
}

fn pane_node(
    state: &AppState,
    scope: &MachineScope,
    tab: &WorkspaceTab,
    pane: PaneId,
    tab_active: bool,
) -> PaneNode {
    let bound = tab.root.session_for_pane(pane);
    let session = bound.and_then(|id| state.session_by_key(&SessionKey::new(scope.clone(), id)));
    let label = match (bound, session) {
        (_, Some(session)) => session_label(session),
        (Some(id), None) => id.chars().take(8).collect(),
        (None, None) => "empty pane".to_owned(),
    };
    PaneNode {
        pane,
        label,
        phase: session.map(AgentPhase::of),
        focused: tab_active && tab.focused_pane == pane,
        missing: bound.is_some() && session.is_none(),
    }
}

fn tab_node(
    state: &AppState,
    scope: &MachineScope,
    tab: &WorkspaceTab,
    index: usize,
    active: bool,
) -> TabNode {
    let panes: Vec<PaneNode> = tab
        .pane_ids()
        .into_iter()
        .map(|pane| pane_node(state, scope, tab, pane, active))
        .collect();
    let title = tab
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            panes
                .iter()
                .find(|pane| pane.pane == tab.focused_pane && pane.phase.is_some())
                .map(|pane| pane.label.clone())
        })
        .unwrap_or_else(|| format!("Tab {}", index + 1));
    TabNode {
        index,
        title,
        active,
        panes,
    }
}

fn space_node(
    state: &AppState,
    machines: &BTreeMap<String, String>,
    space: &WorkspaceSpace,
    index: usize,
) -> SpaceNode {
    let scope = space.scope();
    let active = index == state.layout.active_space;
    let tabs = space
        .tabs
        .iter()
        .enumerate()
        .map(|(tab_index, tab)| {
            tab_node(
                state,
                &scope,
                tab,
                tab_index,
                active && tab_index == space.active_tab,
            )
        })
        .collect();
    let machine = scope.alias().map(str::to_owned);
    let machine_state = machine.as_ref().map(|alias| {
        machines
            .get(&alias.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| "not connected".to_owned())
    });
    SpaceNode {
        index,
        id: space.id.clone(),
        name: space.display_name(),
        machine,
        machine_state,
        active,
        tabs,
    }
}

/// Builds Space → Tab → Pane nodes; `machines` maps lowercase machine aliases to link labels.
#[must_use]
pub fn build_space_tree(state: &AppState, machines: &BTreeMap<String, String>) -> Vec<SpaceNode> {
    state
        .layout
        .spaces
        .iter()
        .enumerate()
        .map(|(index, space)| space_node(state, machines, space, index))
        .collect()
}

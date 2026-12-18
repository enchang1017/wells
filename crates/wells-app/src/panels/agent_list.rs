use std::cmp::Ordering;

use wells_protocol::SessionInfo;

use super::space_tree::{AgentPhase, session_label};
use crate::remote::SessionKey;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentListFilter {
    #[default]
    All,
    Active,
    NeedsYou,
}

impl AgentListFilter {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::NeedsYou => "Needs you",
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Active,
            Self::Active => Self::NeedsYou,
            Self::NeedsYou => Self::All,
        }
    }

    #[must_use]
    pub const fn accepts(self, phase: AgentPhase) -> bool {
        match self {
            Self::All => true,
            Self::Active => !matches!(phase, AgentPhase::Exited),
            Self::NeedsYou => matches!(phase, AgentPhase::NeedsYou),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub key: SessionKey,
    pub name: String,
    pub phase: AgentPhase,
    pub team: Option<String>,
    pub machine: Option<String>,
    pub mounted: bool,
    pub unread: bool,
    pub subagent: bool,
    pub updated_ms: u64,
}

fn row(state: &AppState, key: SessionKey, session: &SessionInfo) -> AgentRow {
    let local = key.scope.is_local();
    let mounted = if local {
        state.layout.find_pane_by_session(&key.id).is_some()
    } else {
        state.layout.find_pane_by_key(&key).is_some()
    };
    AgentRow {
        name: session_label(session),
        phase: AgentPhase::of(session),
        team: session
            .meta
            .team_name
            .clone()
            .or_else(|| session.meta.team_id.clone()),
        machine: key.scope.alias().map(str::to_owned),
        mounted,
        unread: local && state.attention.is_unread(&key.id),
        subagent: session.meta.parent_session_id.is_some(),
        updated_ms: session.status.updated_at_ms.max(session.created_at_ms),
        key,
    }
}

#[must_use]
pub fn compare_rows(a: &AgentRow, b: &AgentRow) -> Ordering {
    a.phase
        .cmp(&b.phase)
        .then_with(|| b.unread.cmp(&a.unread))
        .then_with(|| b.updated_ms.cmp(&a.updated_ms))
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.key.id.cmp(&b.key.id))
}

/// Every local and remote agent, sorted needs-you → working → idle → exited.
#[must_use]
pub fn build_agent_rows(state: &AppState, filter: AgentListFilter) -> Vec<AgentRow> {
    let local = state
        .sessions
        .iter()
        .map(|session| row(state, SessionKey::local(session.id.as_str()), session));
    let remote = state.layout.remote_aliases().into_iter().flat_map(|alias| {
        state
            .remote_sessions
            .sessions(&alias)
            .iter()
            .map(|session| {
                row(
                    state,
                    SessionKey::remote(&alias, session.id.as_str()),
                    session,
                )
            })
            .collect::<Vec<_>>()
    });
    let mut rows: Vec<AgentRow> = local
        .chain(remote)
        .filter(|row| filter.accepts(row.phase))
        .collect();
    rows.sort_by(compare_rows);
    rows
}

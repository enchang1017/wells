use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use wells_protocol::{AgentKind, ProcessState, SessionInfo, SessionPreserveResult};

use crate::layout::{PaneId, SplitNode, WorkspaceLayout};
use crate::remote::LinkKind;
use crate::remote::scope::MachineScope;

mod ui_state;

pub use ui_state::{DaemonRestartUi, RestartStage};

pub const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(10);
pub const FORCE_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartCandidate {
    pub session_id: String,
    pub label: String,
    pub agent: Option<AgentKind>,
    pub resumes: bool,
    pub preserved: bool,
    pub last_cwd: String,
}

impl RestartCandidate {
    pub fn from_session(session: &SessionInfo, preserve: Option<&SessionPreserveResult>) -> Self {
        let agent = session
            .meta
            .agent_kind
            .clone()
            .or_else(|| session.meta.foreground_agent.clone())
            .filter(|kind| *kind != AgentKind::Shell);
        let has_hash = session
            .meta
            .agent_session_hash
            .as_deref()
            .is_some_and(|hash| !hash.trim().is_empty());
        let has_command = preserve.is_some_and(|p| p.recovery_command.is_some());
        Self {
            session_id: session.id.as_str().to_owned(),
            label: session_label(session),
            resumes: agent.is_some() && (has_hash || has_command),
            agent,
            preserved: preserve.is_some_and(|p| p.preserved),
            last_cwd: preserve
                .map(|p| p.last_cwd.clone())
                .filter(|cwd| !cwd.is_empty())
                .unwrap_or_else(|| session.cwd.clone()),
        }
    }

    pub fn note(&self) -> String {
        match (&self.agent, self.resumes) {
            (Some(_), true) => "conversation resumes".to_owned(),
            (Some(_), false) => format!("agent starts a new conversation in {}", self.last_cwd),
            (None, _) => format!("reopens in {}; the running program ends", self.last_cwd),
        }
    }

    fn target(&self) -> RestartTarget {
        RestartTarget {
            session_id: self.session_id.clone(),
            label: self.label.clone(),
        }
    }
}

pub fn session_label(session: &SessionInfo) -> String {
    session
        .name
        .clone()
        .or_else(|| session.address.clone())
        .unwrap_or_else(|| session.id.as_str().chars().take(8).collect())
}

pub fn is_running(session: &SessionInfo) -> bool {
    !matches!(session.process, ProcessState::Exited { .. })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartTarget {
    pub session_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartRequest {
    pub enable: Vec<RestartTarget>,
    pub disable: Vec<RestartTarget>,
    pub keep: Vec<RestartTarget>,
    pub skipped: Vec<RestartTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonRestartCommand {
    Prepare,
    Run(RestartRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonRestartEvent {
    Candidates(Result<Vec<RestartCandidate>, String>),
    Progress(String),
    Failed(String),
    Finished(RestartReport),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub label: String,
    pub old_id: String,
    pub new_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartReport {
    pub restored: Vec<Restored>,
    pub lost: Vec<RestartTarget>,
    pub skipped: Vec<RestartTarget>,
    pub version_warning: Option<String>,
}

impl RestartReport {
    pub fn remap(&self) -> BTreeMap<String, String> {
        self.restored
            .iter()
            .map(|r| (r.old_id.clone(), r.new_id.clone()))
            .collect()
    }

    pub fn summary(&self) -> String {
        let count = self.restored.len();
        let noun = if count == 1 { "session" } else { "sessions" };
        let mut text = format!("Daemon restarted: {count} {noun} restored.");
        let not_restored: Vec<String> = self
            .skipped
            .iter()
            .map(|t| format!("{} (not selected)", t.label))
            .chain(
                self.lost
                    .iter()
                    .map(|t| format!("{} (the new daemon did not recover it)", t.label)),
            )
            .collect();
        if !not_restored.is_empty() {
            text.push_str(&format!(" Not restored: {}.", not_restored.join(", ")));
        }
        if let Some(warning) = &self.version_warning {
            text.push_str(&format!(
                " The daemon is still a different build, so another process may own the socket: \
                 {warning}"
            ));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartSelection {
    candidates: Vec<RestartCandidate>,
    unchecked: BTreeSet<String>,
}

impl RestartSelection {
    pub fn new(candidates: Vec<RestartCandidate>) -> Self {
        Self {
            candidates,
            unchecked: BTreeSet::new(),
        }
    }

    pub fn candidates(&self) -> &[RestartCandidate] {
        &self.candidates
    }

    pub fn is_checked(&self, session_id: &str) -> bool {
        !self.unchecked.contains(session_id)
    }

    pub fn toggled(&self, session_id: &str) -> Self {
        let mut unchecked = self.unchecked.clone();
        if !unchecked.remove(session_id) {
            unchecked.insert(session_id.to_owned());
        }
        Self {
            candidates: self.candidates.clone(),
            unchecked,
        }
    }

    pub fn request(&self) -> RestartRequest {
        let (kept, skipped): (Vec<&RestartCandidate>, Vec<&RestartCandidate>) = self
            .candidates
            .iter()
            .partition(|c| self.is_checked(&c.session_id));
        RestartRequest {
            enable: kept
                .iter()
                .filter(|c| !c.preserved)
                .map(|c| c.target())
                .collect(),
            disable: skipped
                .iter()
                .filter(|c| c.preserved)
                .map(|c| c.target())
                .collect(),
            keep: kept.iter().map(|c| c.target()).collect(),
            skipped: skipped.iter().map(|c| c.target()).collect(),
        }
    }
}

pub fn restart_offered(kind: LinkKind, warning: Option<&str>) -> bool {
    kind == LinkKind::Local && warning.is_some_and(|w| !w.trim().is_empty())
}

pub fn match_recovered(
    expected: &[RestartTarget],
    lineage: &[(String, Option<String>)],
) -> (Vec<Restored>, Vec<RestartTarget>) {
    let by_source: HashMap<&str, &str> = lineage
        .iter()
        .filter_map(|(new_id, from)| from.as_deref().map(|old| (old, new_id.as_str())))
        .collect();
    let mut restored = Vec::new();
    let mut lost = Vec::new();
    for target in expected {
        match by_source.get(target.session_id.as_str()) {
            Some(new_id) => restored.push(Restored {
                label: target.label.clone(),
                old_id: target.session_id.clone(),
                new_id: (*new_id).to_owned(),
            }),
            None => lost.push(target.clone()),
        }
    }
    (restored, lost)
}

pub fn remap_pane_targets(
    desired: &HashMap<PaneId, String>,
    remap: &BTreeMap<String, String>,
    dropped: &BTreeSet<String>,
) -> HashMap<PaneId, String> {
    desired
        .iter()
        .filter(|(_, target)| !dropped.contains(*target) || remap.contains_key(*target))
        .map(|(pane, target)| (*pane, remap.get(target).unwrap_or(target).clone()))
        .collect()
}

pub fn remap_local_panes(
    layout: &mut WorkspaceLayout,
    remap: &BTreeMap<String, String>,
) -> Vec<PaneId> {
    let mut changed = Vec::new();
    for space in layout
        .spaces
        .iter_mut()
        .filter(|space| MachineScope::Local.owns_space_machine(space.machine.as_deref()))
    {
        for tab in &mut space.tabs {
            remap_node(&mut tab.root, remap, &mut changed);
        }
    }
    changed
}

fn remap_node(node: &mut SplitNode, remap: &BTreeMap<String, String>, changed: &mut Vec<PaneId>) {
    match node {
        SplitNode::Leaf {
            pane_id,
            session_id,
        } => {
            if let Some(new_id) = session_id.as_deref().and_then(|id| remap.get(id)) {
                *session_id = Some(new_id.clone());
                changed.push(*pane_id);
            }
        }
        SplitNode::Split { first, second, .. } => {
            remap_node(first, remap, changed);
            remap_node(second, remap, changed);
        }
    }
}

#[cfg(test)]
mod tests;

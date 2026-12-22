//! Remembering closed tabs and reopening them with ⌘⌥T (F55, ADR-0042).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use wells_core::now_epoch_ms;
use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS, SessionInfo};

use super::{PaneRuntime, WellsAppView};
use crate::backend::BackendCommand;
use crate::closed_tabs::{
    ClosedSession, ClosedTab, ClosedTabStack, PaneRestore, RestoreContext, Unavailable,
    UnavailableReason, capture_pane, capture_tab, load_closed_tabs, plan_session, remap_tree,
    save_closed_tabs,
};
use crate::layout::{PaneId, SplitNode, WorkspaceTab};
use crate::remote::{MachineScope, SessionKey};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RestorePlaceholder {
    pub session: ClosedSession,
    pub reason: UnavailableReason,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RestoreReport {
    pub tab_id: u64,
    pub reattached: Vec<(PaneId, String)>,
    pub resumed: Vec<PaneId>,
    pub placeholders: Vec<PaneId>,
}

#[derive(Default)]
pub(super) struct ClosedTabsUi {
    path: Option<PathBuf>,
    stack: ClosedTabStack,
    pub(super) placeholders: HashMap<PaneId, RestorePlaceholder>,
    resuming: HashMap<PaneId, ClosedSession>,
    pub(super) search_path_override: Option<String>,
    #[cfg(test)]
    pub(super) sent_resumes: Vec<(PaneId, wells_protocol::SessionSpawnParams)>,
}

impl ClosedTabsUi {
    pub(super) fn load(path: Option<PathBuf>) -> (Self, Option<String>) {
        let mut ui = Self {
            path,
            ..Self::default()
        };
        let warning = ui.refresh();
        (ui, warning)
    }

    pub(super) fn refresh(&mut self) -> Option<String> {
        let path = self.path.as_deref()?;
        let loaded = load_closed_tabs(path);
        self.stack = loaded.stack;
        loaded.warning
    }

    fn save(&self) -> Option<String> {
        let path: &Path = self.path.as_deref()?;
        save_closed_tabs(path, &self.stack).err()
    }

    fn push(&mut self, entry: ClosedTab) -> Option<String> {
        let warning = self.refresh();
        self.stack.push(entry);
        self.save().or(warning)
    }

    fn take(&mut self, id: Option<u64>) -> (Option<ClosedTab>, Option<String>) {
        let warning = self.refresh();
        let entry = match id {
            Some(id) => self.stack.take(id),
            None => self.stack.pop_latest(),
        };
        let error = entry.as_ref().and_then(|_| self.save());
        (entry, error.or(warning))
    }

    pub(super) fn recent(&self) -> impl Iterator<Item = &ClosedTab> {
        self.stack.recent()
    }
}

impl WellsAppView {
    fn session_in_scope(&self, scope: &MachineScope, id: &str) -> Option<&SessionInfo> {
        self.state
            .session_by_key(&SessionKey::new(scope.clone(), id))
    }

    pub(super) fn capture_closing_tab(&self, index: usize) -> Option<ClosedTab> {
        let space = self.state.layout.active_space();
        let tab = space.tabs.get(index)?;
        let scope = space.scope();
        capture_tab(
            tab,
            space,
            |id| self.session_in_scope(&scope, id),
            now_epoch_ms(),
        )
    }

    pub(super) fn capture_closing_pane(&self, pane_id: PaneId) -> Option<ClosedTab> {
        let space_idx = self.state.layout.space_for_pane(pane_id)?;
        let space = self.state.layout.spaces.get(space_idx)?;
        let tab = space
            .tabs
            .iter()
            .find(|tab| tab.root.contains_pane(pane_id))?;
        let scope = space.scope();
        if tab.pane_count() <= 1 {
            return capture_tab(
                tab,
                space,
                |id| self.session_in_scope(&scope, id),
                now_epoch_ms(),
            );
        }
        let id = tab.root.session_for_pane(pane_id)?;
        let session = self.session_in_scope(&scope, id)?;
        Some(capture_pane(pane_id, session, space, now_epoch_ms()))
    }

    pub(super) fn remember_closed(&mut self, entry: Option<ClosedTab>) {
        if let Some(entry) = entry
            && let Some(error) = self.closed_tabs.push(entry)
        {
            self.state.status_banner = Some(error);
        }
    }

    pub(super) fn reopen_closed_tab(&mut self, id: Option<u64>) -> Option<RestoreReport> {
        let (entry, warning) = self.closed_tabs.take(id);
        let Some(entry) = entry else {
            self.state.status_banner = Some(warning.unwrap_or_else(|| {
                if id.is_some() {
                    "That closed tab was already reopened.".to_owned()
                } else {
                    "No closed tabs to reopen.".to_owned()
                }
            }));
            return None;
        };
        self.show_terminal();
        self.state.history.close();
        let space_idx = self.restore_space_index(&entry);
        self.state.layout.select_space(space_idx);
        let (tab_id, pairs) = self.install_restored_tab(space_idx, &entry);
        let mut report = self.restore_panes(&entry, &pairs);
        report.tab_id = tab_id;
        self.closed_tabs
            .placeholders
            .retain(|pane, _| self.state.layout.contains_pane(*pane));
        self.save_layout();
        self.sync_pane_attachments();
        self.request_inspector_refresh(false);
        self.state.status_banner = Some(restore_banner(&entry, &report, warning));
        Some(report)
    }

    fn restore_space_index(&mut self, entry: &ClosedTab) -> usize {
        let scope = MachineScope::from_space_machine(entry.machine.as_deref());
        let layout = &self.state.layout;
        if let Some(index) = layout.spaces.iter().position(|s| s.id == entry.space_id) {
            return index;
        }
        if layout.active_space().scope() == scope {
            return layout.active_space;
        }
        if let Some(index) = layout.spaces.iter().position(|s| s.scope() == scope) {
            return index;
        }
        let (_, pane_id) =
            self.state
                .layout
                .create_space(String::new(), entry.machine.clone(), None);
        self.panes.entry(pane_id).or_default();
        self.state.layout.active_space
    }

    fn install_restored_tab(
        &mut self,
        space_idx: usize,
        entry: &ClosedTab,
    ) -> (u64, Vec<(PaneId, PaneId)>) {
        let layout = &mut self.state.layout;
        let (root, pairs) = remap_tree(&entry.root, &mut || layout.alloc_pane_id());
        let mapped = |old: PaneId| pairs.iter().find(|(o, _)| *o == old).map(|(_, n)| *n);
        let focused_pane = mapped(entry.focused_pane).unwrap_or_else(|| root.first_pane());
        let tab = WorkspaceTab {
            id: layout.alloc_tab_id(),
            title: entry.title.clone(),
            pinned: false,
            zoomed_pane: entry.zoomed_pane.and_then(mapped),
            root,
            focused_pane,
            tool: None,
        };
        let tab_id = tab.id;
        let space = &mut layout.spaces[space_idx];
        let lone_empty = space.tabs.len() == 1
            && !space.tabs[0].pinned
            && matches!(
                space.tabs[0].root,
                SplitNode::Leaf {
                    session_id: None,
                    ..
                }
            );
        let replaced = if lone_empty {
            let old = std::mem::replace(&mut space.tabs[0], tab);
            space.active_tab = 0;
            old.pane_ids()
        } else {
            space.tabs.push(tab);
            space.active_tab = space.tabs.len() - 1;
            Vec::new()
        };
        self.cleanup_detached_panes(replaced);
        let size = self.restore_pane_size();
        for (_, pane) in &pairs {
            let mut rt = PaneRuntime {
                measured: size,
                ..PaneRuntime::default()
            };
            rt.grid.resize(size.0, size.1);
            self.panes.insert(*pane, rt);
        }
        (tab_id, pairs)
    }

    pub(super) fn restore_pane_size(&self) -> (u16, u16) {
        self.panes
            .get(&self.state.layout.focused_pane_id())
            .map(|rt| rt.measured)
            .filter(|(cols, rows)| *cols > 0 && *rows > 0)
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS))
    }

    pub(super) fn restore_search_path(&self) -> String {
        if let Some(path) = &self.closed_tabs.search_path_override {
            return path.clone();
        }
        self.backend
            .login_path()
            .map(str::to_owned)
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
    }

    fn plan_restore(
        &self,
        entry: &ClosedTab,
        pairs: &[(PaneId, PaneId)],
    ) -> Vec<(PaneId, PaneRestore)> {
        let scope = MachineScope::from_space_machine(entry.machine.as_deref());
        let online = self
            .link_status(&scope)
            .is_some_and(|status| status.accepts_input());
        let live: Vec<SessionInfo> = match &scope {
            MachineScope::Local => self.state.sessions.clone(),
            MachineScope::Remote(alias) => self.state.remote_sessions.sessions(alias).to_vec(),
        };
        let search_path = self.restore_search_path();
        let ctx = RestoreContext {
            machine: entry.machine.as_deref(),
            online,
            live: &live,
            search_path: &search_path,
            registry: &self.state.registry,
        };
        pairs
            .iter()
            .map(|(old, new)| {
                let plan = entry
                    .root
                    .session_for_pane(*old)
                    .and_then(|id| entry.session(id))
                    .map_or(PaneRestore::Empty, |session| plan_session(session, &ctx));
                (*new, plan)
            })
            .collect()
    }

    fn restore_panes(&mut self, entry: &ClosedTab, pairs: &[(PaneId, PaneId)]) -> RestoreReport {
        let scope = MachineScope::from_space_machine(entry.machine.as_deref());
        let mut report = RestoreReport::default();
        for (pane, plan) in self.plan_restore(entry, pairs) {
            match plan {
                PaneRestore::Empty => {}
                PaneRestore::Reattach { session_id } => {
                    self.assign_and_attach_key(pane, SessionKey::new(scope.clone(), &session_id));
                    report.reattached.push((pane, session_id));
                }
                PaneRestore::Resume { params, replaces } => {
                    let session = entry.session(&replaces).cloned();
                    if session.is_some_and(|s| self.send_resume(pane, s, params, replaces)) {
                        report.resumed.push(pane);
                    } else {
                        report.placeholders.push(pane);
                    }
                }
                PaneRestore::Unavailable(found) => {
                    let Unavailable { session, reason } = *found;
                    self.closed_tabs
                        .placeholders
                        .insert(pane, RestorePlaceholder { session, reason });
                    report.placeholders.push(pane);
                }
            }
        }
        report
    }

    pub(super) fn send_resume(
        &mut self,
        pane: PaneId,
        session: ClosedSession,
        params: Box<wells_protocol::SessionSpawnParams>,
        replaces: String,
    ) -> bool {
        if let Some(team_id) = &session.team_id {
            self.archive_requested.remove(team_id);
        }
        let (cols, rows) = self
            .panes
            .get(&pane)
            .map_or((DEFAULT_COLS, DEFAULT_ROWS), |rt| rt.measured);
        self.spawning_panes.insert(pane);
        self.closed_tabs.resuming.insert(pane, session.clone());
        #[cfg(test)]
        self.closed_tabs
            .sent_resumes
            .push((pane, (*params).clone()));
        let sent = self.send_for_pane(
            pane,
            BackendCommand::ResumeIntoPane {
                pane_id: pane,
                params,
                replaces,
                cols,
                rows,
            },
        );
        if !sent {
            self.restore_spawn_failed(pane, "Wells could not reach the daemon.");
        }
        sent
    }

    pub(super) fn restore_spawned(&mut self, pane: PaneId) {
        self.closed_tabs.resuming.remove(&pane);
        self.closed_tabs.placeholders.remove(&pane);
    }

    pub(super) fn restore_spawn_failed(&mut self, pane: PaneId, message: &str) {
        if let Some(session) = self.closed_tabs.resuming.remove(&pane) {
            self.spawning_panes.remove(&pane);
            self.closed_tabs.placeholders.insert(
                pane,
                RestorePlaceholder {
                    session,
                    reason: UnavailableReason::ResumeFailed(message.to_owned()),
                },
            );
        }
    }

    pub(super) fn restore_matched_running(&mut self, pane: PaneId, session_id: String) {
        self.closed_tabs.resuming.remove(&pane);
        self.spawning_panes.remove(&pane);
        if self.assign_and_attach_key(pane, SessionKey::new(MachineScope::Local, &session_id)) {
            self.state.status_banner =
                Some("That work was already running; Wells reattached it.".to_owned());
        }
    }
}

fn restore_banner(entry: &ClosedTab, report: &RestoreReport, warning: Option<String>) -> String {
    let mut parts = Vec::new();
    if !report.reattached.is_empty() {
        parts.push(format!("{} reattached", report.reattached.len()));
    }
    if !report.resumed.is_empty() {
        parts.push(format!("{} resuming", report.resumed.len()));
    }
    if !report.placeholders.is_empty() {
        parts.push(format!("{} need a choice", report.placeholders.len()));
    }
    let mut banner = format!("Reopened {}", entry.label());
    if !parts.is_empty() {
        banner = format!("{banner}: {}", parts.join(", "));
    }
    match warning {
        Some(warning) => format!("{banner}. {warning}"),
        None => banner,
    }
}

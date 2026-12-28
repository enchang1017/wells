//! Machine-scoped lookups over the workspace layout (ADR-0033).

use std::collections::BTreeSet;

use crate::layout::{ClosePaneOutcome, PaneId, WorkspaceLayout, WorkspaceSpace};
use crate::remote::{MachineScope, SessionKey};

impl WorkspaceSpace {
    pub fn scope(&self) -> MachineScope {
        MachineScope::from_space_machine(self.machine.as_deref())
    }
}

impl WorkspaceLayout {
    /// Machine scope of the Space owning `pane_id`.
    pub fn scope_for_pane(&self, pane_id: PaneId) -> Option<MachineScope> {
        self.space_for_pane(pane_id)
            .and_then(|idx| self.spaces.get(idx))
            .map(WorkspaceSpace::scope)
    }

    /// `(machine, session)` key of the session bound to `pane_id`.
    pub fn session_key_for_pane(&self, pane_id: PaneId) -> Option<SessionKey> {
        let scope = self.scope_for_pane(pane_id)?;
        let id = self.session_for_pane(pane_id)?;
        Some(SessionKey::new(scope, id))
    }

    pub fn find_pane_by_key(&self, key: &SessionKey) -> Option<PaneId> {
        self.find_pane_by_session_in(&key.scope, &key.id)
    }

    /// Closes every pane bound to a removed session: the leaf goes away, an emptied tab closes,
    /// and a pinned or last tab keeps an empty pane instead. Returns every affected pane.
    pub fn close_session_panes_in(&mut self, key: &SessionKey) -> Vec<PaneId> {
        let mut affected = Vec::new();
        while let Some(pane_id) = self.find_pane_by_key(key) {
            affected.push(pane_id);
            if let ClosePaneOutcome::PinnedTabProtected | ClosePaneOutcome::CloseWindow =
                self.close_pane(pane_id)
            {
                self.assign_session_to_pane(pane_id, None);
            }
            if self.session_for_pane(pane_id) == Some(key.id.as_str()) {
                self.assign_session_to_pane(pane_id, None);
            }
        }
        affected
    }

    pub fn remove_session_panes_in(&mut self, key: &SessionKey) -> Vec<PaneId> {
        self.retain_sessions_in(&key.scope, |bound| bound != key.id)
    }

    /// Keys of the sessions bound in one tab of the active Space.
    pub fn session_keys_in_tab(&self, index: usize) -> Vec<SessionKey> {
        let scope = self.active_space().scope();
        self.session_ids_in_tab(index)
            .into_iter()
            .map(|id| SessionKey::new(scope.clone(), id))
            .collect()
    }

    /// Removes dismissals of `scope` whose session `keep` rejects; other machines are untouched.
    pub fn retain_dismissed_sessions_in(
        &mut self,
        scope: &MachineScope,
        keep: impl Fn(&str) -> bool,
    ) -> bool {
        let before = self.dismissed_sidebar_sessions.len();
        self.dismissed_sidebar_sessions.retain(|entry| {
            let (machine, id) = match entry.split_once(':') {
                Some((alias, id)) => (Some(alias), id),
                None => (None, entry.as_str()),
            };
            !scope.owns_space_machine(machine) || keep(id)
        });
        before != self.dismissed_sidebar_sessions.len()
    }

    /// Session bound to the focused pane only when the active Space is local.
    pub fn active_local_session_id(&self) -> Option<&str> {
        if self.active_space().scope().is_local() {
            self.active_session_id()
        } else {
            None
        }
    }

    /// Distinct remote machine aliases referenced by any Space.
    pub fn remote_aliases(&self) -> BTreeSet<String> {
        self.spaces
            .iter()
            .filter_map(|space| space.scope().alias().map(str::to_owned))
            .collect()
    }

    pub fn panes_in_scope(&self, scope: &MachineScope) -> Vec<PaneId> {
        let mut ids = Vec::new();
        for space in self.spaces.iter().filter(|s| s.scope() == *scope) {
            for tab in &space.tabs {
                tab.root.collect_pane_ids(&mut ids);
            }
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_with_remote_space() -> (WorkspaceLayout, PaneId, PaneId) {
        let mut layout = WorkspaceLayout::default();
        let local_pane = layout.focused_pane_id();
        layout.assign_session_to_pane(local_pane, Some("same0001".to_owned()));
        let (_, remote_pane) = layout.create_space(
            String::new(),
            Some("GPU".to_owned()),
            Some("/srv/app".to_owned()),
        );
        layout.assign_session_to_pane(remote_pane, Some("same0001".to_owned()));
        (layout, local_pane, remote_pane)
    }

    #[test]
    fn same_session_id_on_two_machines_maps_to_distinct_panes() {
        let (layout, local_pane, remote_pane) = layout_with_remote_space();
        assert_eq!(
            layout.find_pane_by_key(&SessionKey::local("same0001")),
            Some(local_pane)
        );
        assert_eq!(
            layout.find_pane_by_key(&SessionKey::remote("gpu", "same0001")),
            Some(remote_pane)
        );
        assert_eq!(layout.find_pane_by_session("same0001"), Some(local_pane));
        assert_eq!(
            layout.session_key_for_pane(remote_pane),
            Some(SessionKey::remote("gpu", "same0001"))
        );
        assert_eq!(
            layout.space_for_session("same0001"),
            layout.space_for_pane(local_pane)
        );
    }

    #[test]
    fn local_reconcile_never_clears_remote_panes() {
        let (mut layout, local_pane, remote_pane) = layout_with_remote_space();
        let cleared = layout.retain_sessions(|_| false);
        assert_eq!(cleared, vec![local_pane]);
        assert_eq!(layout.session_for_pane(remote_pane), Some("same0001"));
    }

    #[test]
    fn remote_removal_only_clears_that_machine() {
        let (mut layout, local_pane, remote_pane) = layout_with_remote_space();
        let cleared = layout.remove_session_panes_in(&SessionKey::remote("gpu", "same0001"));
        assert_eq!(cleared, vec![remote_pane]);
        assert_eq!(layout.session_for_pane(local_pane), Some("same0001"));
        assert!(
            layout
                .remove_session_panes_in(&SessionKey::remote("other", "same0001"))
                .is_empty()
        );
    }

    #[test]
    fn mounted_ids_and_active_session_ignore_remote_spaces() {
        let (mut layout, _, remote_pane) = layout_with_remote_space();
        layout.retain_sessions(|_| false);
        assert!(layout.mounted_session_ids().is_empty());
        layout.focus_pane(remote_pane);
        assert_eq!(layout.active_session_id(), Some("same0001"));
        assert_eq!(layout.active_local_session_id(), None);
        assert_eq!(
            layout.remote_aliases().into_iter().collect::<Vec<_>>(),
            vec!["gpu".to_owned()]
        );
        assert_eq!(
            layout.panes_in_scope(&MachineScope::remote("gpu")),
            vec![remote_pane]
        );
    }

    #[test]
    fn tabs_never_move_between_machines() {
        let (mut layout, _, _) = layout_with_remote_space();
        let remote_space = layout.spaces[1].id.clone();
        layout.select_space(0);
        let tab_id = layout.active_tab().id;
        assert_eq!(
            layout.move_tab_to_space(tab_id, &remote_space),
            crate::layout::MoveTabOutcome::MachineMismatch
        );
        assert_eq!(layout.spaces[0].tabs.len(), 1);
    }

    fn local(id: &str) -> SessionKey {
        SessionKey::new(MachineScope::Local, id)
    }

    #[test]
    fn removed_session_in_its_own_tab_closes_the_tab() {
        let mut layout = WorkspaceLayout::default();
        let first = layout.focused_pane_id();
        layout.assign_session_to_pane(first, Some("lead".into()));
        let (_, worker) = layout.open_session_in_new_tab("w1");
        assert_eq!(layout.tabs().len(), 2);

        let affected = layout.close_session_panes_in(&local("w1"));
        assert_eq!(affected, vec![worker]);
        assert_eq!(layout.tabs().len(), 1);
        assert!(!layout.contains_pane(worker));
        assert_eq!(layout.active_tab_index(), 0);
        assert_eq!(layout.session_for_pane(first), Some("lead"));
    }

    #[test]
    fn removed_session_in_a_split_collapses_to_its_sibling() {
        let mut layout = WorkspaceLayout::default();
        let first = layout.focused_pane_id();
        layout.assign_session_to_pane(first, Some("lead".into()));
        let second = layout.split_focused(crate::layout::SplitAxis::Horizontal);
        layout.assign_session_to_pane(second, Some("w1".into()));

        assert_eq!(layout.close_session_panes_in(&local("w1")), vec![second]);
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.tabs()[0].pane_count(), 1);
        assert!(!layout.contains_pane(second));
        assert_eq!(layout.session_for_pane(first), Some("lead"));
        assert_eq!(layout.focused_pane_id(), first);
    }

    #[test]
    fn removed_session_in_the_last_tab_leaves_an_empty_pane() {
        let mut layout = WorkspaceLayout::default();
        let only = layout.focused_pane_id();
        layout.assign_session_to_pane(only, Some("w1".into()));

        assert_eq!(layout.close_session_panes_in(&local("w1")), vec![only]);
        assert_eq!(layout.tabs().len(), 1);
        assert!(layout.contains_pane(only));
        assert_eq!(layout.session_for_pane(only), None);
    }

    #[test]
    fn removed_session_in_a_pinned_tab_keeps_the_tab_and_every_copy_is_handled() {
        let mut layout = WorkspaceLayout::default();
        let first = layout.focused_pane_id();
        layout.assign_session_to_pane(first, Some("lead".into()));
        let (pinned_tab, pinned) = layout.open_session_in_new_tab("w1");
        layout.toggle_pin_tab(pinned_tab);
        let (_, copy) = layout.open_session_in_new_tab("w1");

        let affected = layout.close_session_panes_in(&local("w1"));
        assert_eq!(affected.len(), 2);
        assert!(affected.contains(&pinned) && affected.contains(&copy));
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.session_for_pane(pinned), None);
        assert!(!layout.contains_pane(copy));
        assert_eq!(layout.session_for_pane(first), Some("lead"));
    }

    #[test]
    fn removing_an_unmounted_session_changes_nothing() {
        let mut layout = WorkspaceLayout::default();
        let first = layout.focused_pane_id();
        layout.assign_session_to_pane(first, Some("lead".into()));
        assert!(layout.close_session_panes_in(&local("ghost")).is_empty());
        assert_eq!(layout.session_for_pane(first), Some("lead"));
    }

    #[test]
    fn local_removal_never_closes_a_remote_twin() {
        let (mut layout, local_pane, remote_pane) = layout_with_remote_space();
        assert_eq!(
            layout.close_session_panes_in(&local("same0001")),
            vec![local_pane]
        );
        assert_eq!(layout.session_for_pane(remote_pane), Some("same0001"));
    }

    #[test]
    fn dismissals_are_pruned_per_machine() {
        let mut layout = WorkspaceLayout::default();
        let keys = [
            SessionKey::local("same0001"),
            SessionKey::remote("gpu", "same0001"),
            SessionKey::remote("build", "same0001"),
        ];
        layout.dismiss_unreferenced_sessions(keys.clone());
        assert!(!layout.retain_dismissed_sessions(|_| true));
        assert!(layout.retain_dismissed_sessions(|_| false));
        assert!(layout.retain_dismissed_sessions_in(&MachineScope::remote("GPU"), |_| false));
        let left = keys.map(|key| layout.is_sidebar_session_dismissed(&key.qualified()));
        assert_eq!(left, [false, false, true]);
    }
}

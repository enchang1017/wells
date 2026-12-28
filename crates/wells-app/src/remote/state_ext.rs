//! Machine-aware session lookups and reducers on [`AppState`] (ADR-0033).

use wells_protocol::{DaemonEvent, SessionInfo};

use crate::layout::PaneId;
use crate::state::AppState;

use super::scope::{MachineScope, SessionKey};

impl AppState {
    pub fn session_by_key(&self, key: &SessionKey) -> Option<&SessionInfo> {
        match key.scope {
            MachineScope::Local => self.session_by_id(&key.id),
            MachineScope::Remote(_) => self.remote_sessions.get(key),
        }
    }

    /// Session bound to `pane_id`, looked up on the daemon of the pane's Space.
    pub fn session_for_pane_scoped(&self, pane_id: PaneId) -> Option<&SessionInfo> {
        let key = self.layout.session_key_for_pane(pane_id)?;
        self.session_by_key(&key)
    }

    /// Replaces one machine's session list and clears that machine's panes whose session is gone.
    pub fn apply_remote_sessions(
        &mut self,
        alias: &str,
        sessions: Vec<SessionInfo>,
    ) -> Vec<PaneId> {
        self.remote_sessions.replace(alias, sessions);
        let scope = MachineScope::remote(alias);
        let present = self.remote_sessions.clone();
        let cleared = self.layout.retain_sessions_in(&scope, |id| {
            present.contains(&SessionKey::new(scope.clone(), id))
        });
        self.layout.retain_dismissed_sessions_in(&scope, |id| {
            present.contains(&SessionKey::new(scope.clone(), id))
        });
        self.forget_live(&cleared);
        cleared
    }

    /// Applies a remote daemon event; returns that machine's panes cleared by a removal.
    pub fn apply_remote_event(&mut self, alias: &str, event: &DaemonEvent) -> Vec<PaneId> {
        let Some(removed) = self.remote_sessions.apply_event(alias, event) else {
            return Vec::new();
        };
        self.drop_remote_session(&removed)
    }

    /// Forgets a session its daemon no longer has; returns that machine's panes it was bound to.
    pub fn drop_remote_session(&mut self, key: &SessionKey) -> Vec<PaneId> {
        self.remote_sessions.remove(key);
        let cleared = self.layout.close_session_panes_in(key);
        self.forget_live(&cleared);
        cleared
    }

    /// Sessions listed for `alias`, without exited ones the user already closed.
    pub fn visible_remote_sessions(&self, alias: &str) -> Vec<&SessionInfo> {
        self.remote_sessions
            .sessions(alias)
            .iter()
            .filter(|session| {
                let key = SessionKey::remote(alias, session.id.as_str());
                !session.process.is_exited()
                    || !self.layout.is_sidebar_session_dismissed(&key.qualified())
                    || self.layout.find_pane_by_key(&key).is_some()
            })
            .collect()
    }

    /// Marks every pane of `scope` as no longer streaming (its link went down).
    pub fn detach_scope(&mut self, scope: &MachineScope) -> Vec<PaneId> {
        let panes = self.layout.panes_in_scope(scope);
        self.forget_live(&panes);
        panes
    }

    fn forget_live(&mut self, panes: &[PaneId]) {
        for pane_id in panes {
            self.live_panes.remove(pane_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use wells_protocol::SessionId;

    use super::*;
    use crate::remote::sessions::tests::session;

    fn state_with_twin_sessions() -> (AppState, PaneId, PaneId) {
        let mut state = AppState::default();
        let local_pane = state.layout.focused_pane_id();
        state
            .layout
            .assign_session_to_pane(local_pane, Some("same0001".to_owned()));
        let (_, remote_pane) =
            state
                .layout
                .create_space(String::new(), Some("gpu".to_owned()), None);
        state
            .layout
            .assign_session_to_pane(remote_pane, Some("same0001".to_owned()));
        state.apply_sessions(vec![session("same0001", "worker", "t1")]);
        state.apply_remote_sessions("gpu", vec![session("same0001", "worker", "t1")]);
        state.live_panes.insert(local_pane, "same0001".to_owned());
        state.live_panes.insert(remote_pane, "same0001".to_owned());
        (state, local_pane, remote_pane)
    }

    #[test]
    fn pane_lookup_uses_the_pane_machine() {
        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        state.sessions[0].cwd = "/local/app".to_owned();
        assert_eq!(
            state
                .session_for_pane_scoped(local_pane)
                .map(|s| s.cwd.as_str()),
            Some("/local/app")
        );
        assert_eq!(
            state
                .session_for_pane_scoped(remote_pane)
                .map(|s| s.cwd.as_str()),
            Some("/srv/app")
        );
        state.layout.focus_pane(remote_pane);
        assert_eq!(state.focused_session_cwd().as_deref(), Some("/srv/app"));
        assert!(state.inspector_view_model().is_none());
    }

    #[test]
    fn local_removal_of_twin_keeps_remote_pane_bound_and_live() {
        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        let cleared = state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("same0001"),
            name: None,
            timestamp_ms: 9,
        });
        assert_eq!(cleared, vec![local_pane]);
        assert_eq!(state.layout.session_for_pane(remote_pane), Some("same0001"));
        assert!(state.live_panes.contains_key(&remote_pane));
    }

    #[test]
    fn exited_session_keeps_its_tab_until_removed() {
        let (mut state, local_pane, _) = state_with_twin_sessions();
        state.layout.focus_pane(local_pane);
        let (_, worker) = state.layout.open_session_in_new_tab("w1");
        state.apply_sessions(vec![
            session("same0001", "worker", "t1"),
            session("w1", "w1", "t2"),
        ]);
        let tabs_before = state.layout.tabs().len();
        state.apply_event(&DaemonEvent::SessionExited {
            session_id: SessionId::new("w1"),
            name: None,
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 5,
        });
        assert_eq!(state.layout.session_for_pane(worker), Some("w1"));
        assert_eq!(state.layout.tabs().len(), tabs_before);

        let cleared = state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("w1"),
            name: None,
            timestamp_ms: 6,
        });
        assert_eq!(cleared, vec![worker]);
        assert!(!state.layout.contains_pane(worker));
        assert_eq!(state.layout.tabs().len(), tabs_before - 1);
        assert_eq!(state.layout.session_for_pane(local_pane), Some("same0001"));
    }

    #[test]
    fn local_snapshot_without_twin_keeps_remote_pane() {
        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        state.apply_sessions(Vec::new());
        assert_eq!(state.layout.session_for_pane(local_pane), None);
        assert_eq!(state.layout.session_for_pane(remote_pane), Some("same0001"));
    }

    #[test]
    fn remote_snapshot_and_removal_only_touch_that_machine() {
        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        let cleared = state.apply_remote_sessions("gpu", Vec::new());
        assert_eq!(cleared, vec![remote_pane]);
        assert!(!state.live_panes.contains_key(&remote_pane));
        assert_eq!(state.layout.session_for_pane(local_pane), Some("same0001"));

        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        let cleared = state.apply_remote_event(
            "gpu",
            &DaemonEvent::SessionRemoved {
                session_id: SessionId::new("same0001"),
                name: None,
                timestamp_ms: 9,
            },
        );
        assert_eq!(cleared, vec![remote_pane]);
        assert_eq!(state.layout.session_for_pane(local_pane), Some("same0001"));
        assert_eq!(state.sessions.len(), 1);
    }

    #[test]
    fn link_loss_detaches_only_that_machine() {
        let (mut state, local_pane, remote_pane) = state_with_twin_sessions();
        let detached = state.detach_scope(&MachineScope::remote("gpu"));
        assert_eq!(detached, vec![remote_pane]);
        assert!(state.live_panes.contains_key(&local_pane));
        assert_eq!(state.layout.session_for_pane(remote_pane), Some("same0001"));
    }

    #[test]
    fn space_summary_counts_remote_sessions_from_their_machine() {
        let (mut state, _, _) = state_with_twin_sessions();
        state.sessions[0].status.state = wells_protocol::AgentState::Working;
        let summaries = state.space_summaries();
        assert_eq!(summaries[0].working_count, 1);
        assert_eq!(summaries[1].working_count, 0);
    }
}

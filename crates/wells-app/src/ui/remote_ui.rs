//! Routing panes to their machine's daemon, remote link events and input dropping (ADR-0033).

use std::time::{Duration, Instant};

use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS, SessionInfo};

use super::WellsAppView;
use crate::backend::{BackendCommand, BackendEvent};
use crate::layout::PaneId;
use crate::remote::{
    InputDecision, LinkStatus, MachineScope, SessionKey, pane_event_accepted, pane_input_decision,
};

const INPUT_NOTICE_TTL: Duration = Duration::from_secs(6);

/// Most recent "input not sent" notice shown over a pane.
#[derive(Debug, Clone)]
pub(super) struct InputNotice {
    pub pane_id: Option<PaneId>,
    pub message: String,
    pub shown_at: Instant,
}

fn event_pane(event: &BackendEvent) -> Option<PaneId> {
    match event {
        BackendEvent::PaneSpawned { pane_id, .. }
        | BackendEvent::PaneSpawnFailed { pane_id, .. }
        | BackendEvent::PaneMatchedRunning { pane_id, .. }
        | BackendEvent::PaneSnapshot { pane_id, .. }
        | BackendEvent::PaneOutput { pane_id, .. }
        | BackendEvent::PaneDetached { pane_id, .. }
        | BackendEvent::AttachFailed { pane_id, .. } => Some(*pane_id),
        _ => None,
    }
}

impl WellsAppView {
    pub(super) fn pane_scope(&self, pane_id: PaneId) -> MachineScope {
        self.state
            .layout
            .scope_for_pane(pane_id)
            .unwrap_or(MachineScope::Local)
    }

    /// Drops pane events emitted by a daemon that does not own the pane.
    pub(super) fn pane_event_in_scope(&self, scope: &MachineScope, event: &BackendEvent) -> bool {
        let Some(pane_id) = event_pane(event) else {
            return true;
        };
        if !self.state.layout.contains_pane(pane_id) {
            return true;
        }
        pane_event_accepted(scope, self.state.layout.scope_for_pane(pane_id).as_ref())
    }

    pub(super) fn link_status(&self, scope: &MachineScope) -> Option<LinkStatus> {
        match scope {
            MachineScope::Local => Some(if self.state.daemon_connected {
                LinkStatus::Connected
            } else {
                LinkStatus::Disconnected {
                    attempt: 0,
                    last_error: None,
                }
            }),
            MachineScope::Remote(alias) => self.remote.status(alias).cloned(),
        }
    }

    pub(super) fn send_to_scope(&mut self, scope: &MachineScope, cmd: BackendCommand) -> bool {
        let alias = match scope {
            MachineScope::Local => return self.backend.send(cmd),
            MachineScope::Remote(alias) => alias.clone(),
        };
        let spawn_pane = match &cmd {
            BackendCommand::SpawnIntoPane { pane_id, .. }
            | BackendCommand::ResumeIntoPane { pane_id, .. } => Some(*pane_id),
            _ => None,
        };
        match self.remote.send(&alias, cmd) {
            Ok(()) => true,
            Err(message) => {
                if let Some(pane_id) = spawn_pane {
                    self.spawning_panes.remove(&pane_id);
                }
                self.state.status_banner = Some(message);
                false
            }
        }
    }

    pub(super) fn send_for_pane(&mut self, pane_id: PaneId, cmd: BackendCommand) -> bool {
        let scope = self.pane_scope(pane_id);
        self.send_to_scope(&scope, cmd)
    }

    /// Detaches a pane on every link: the pane may already be gone from the layout.
    pub(super) fn detach_everywhere(&mut self, pane_id: PaneId) {
        self.backend.send(BackendCommand::DetachPane { pane_id });
        for alias in self.remote.aliases() {
            let _ = self
                .remote
                .send(&alias, BackendCommand::DetachPane { pane_id });
        }
    }

    /// Writes keystrokes to a pane, or drops them with a notice when its link is down.
    pub(super) fn send_pane_input(&mut self, pane_id: PaneId, bytes: Vec<u8>) {
        let scope = self.pane_scope(pane_id);
        let connected = self
            .link_status(&scope)
            .is_some_and(|status| status.accepts_input());
        let bound = self.state.layout.session_for_pane(pane_id);
        let live =
            bound.is_some() && self.state.live_panes.get(&pane_id).map(String::as_str) == bound;
        match pane_input_decision(&scope, connected, live) {
            InputDecision::Send => {
                self.send_to_scope(&scope, BackendCommand::SendRawInput { pane_id, bytes });
            }
            InputDecision::Drop(message) => self.note_input_dropped(Some(pane_id), message),
        }
    }

    /// Called when a keystroke had no live pane to go to; explains why when a link is down.
    pub(super) fn note_unsent_input(&mut self) {
        if !self.surface.is_terminal() {
            return;
        }
        let pane_id = self.state.layout.focused_pane_id();
        if self.state.layout.session_for_pane(pane_id).is_none() {
            return;
        }
        let scope = self.pane_scope(pane_id);
        let connected = self
            .link_status(&scope)
            .is_some_and(|status| status.accepts_input());
        if let InputDecision::Drop(message) = pane_input_decision(&scope, connected, false) {
            self.note_input_dropped(Some(pane_id), message);
        }
    }

    pub(super) fn note_input_dropped(&mut self, pane_id: Option<PaneId>, message: String) {
        let repeat = self
            .input_notice
            .as_ref()
            .is_some_and(|n| n.pane_id == pane_id && n.message == message);
        if !repeat {
            self.state.status_banner = Some(message.clone());
            self.record_inbox_input_dropped(pane_id, &message);
        }
        self.input_notice = Some(InputNotice {
            pane_id,
            message,
            shown_at: Instant::now(),
        });
    }

    pub(super) fn input_notice_for(&self, pane_id: PaneId) -> Option<&InputNotice> {
        self.input_notice.as_ref().filter(|notice| {
            notice.shown_at.elapsed() < INPUT_NOTICE_TTL
                && (notice.pane_id == Some(pane_id)
                    || (notice.pane_id.is_none() && self.state.layout.focused_pane_id() == pane_id))
        })
    }

    pub(super) fn forget_scope_streams(&mut self, scope: &MachineScope) {
        for pane_id in self.state.detach_scope(scope) {
            if let Some(rt) = self.panes.get_mut(&pane_id) {
                rt.pending_attach = None;
            }
            self.spawning_panes.remove(&pane_id);
        }
    }

    pub(super) fn store_scoped_session(&mut self, scope: &MachineScope, session: SessionInfo) {
        match scope {
            MachineScope::Local => self.state.upsert_session(session),
            MachineScope::Remote(alias) => self.state.remote_sessions.upsert(alias, session),
        }
    }

    /// Binds `key` to `pane_id` and attaches it on the key's daemon; refuses cross-machine binds.
    pub(super) fn assign_and_attach_key(&mut self, pane_id: PaneId, key: SessionKey) -> bool {
        if !self.state.layout.contains_pane(pane_id) {
            return false;
        }
        if self.pane_scope(pane_id) != key.scope {
            self.state.status_banner = Some(format!(
                "Session {} runs on {}; open it in a Space on that machine.",
                key.id, key.scope
            ));
            return false;
        }
        let already_live = self.state.live_panes.get(&pane_id) == Some(&key.id)
            && self.state.layout.session_for_pane(pane_id) == Some(key.id.as_str());
        self.state.layout.restore_sidebar_session(&key.qualified());
        self.spawning_panes.remove(&pane_id);
        self.state
            .layout
            .assign_session_to_pane(pane_id, Some(key.id.clone()));
        self.save_layout();
        self.request_inspector_refresh(false);
        if already_live {
            return true;
        }
        self.clear_pane_interaction(pane_id);
        self.pane_runtime_mut(pane_id).pending_attach = Some(key.id.clone());
        self.send_to_scope(
            &key.scope,
            BackendCommand::AttachPane {
                pane_id,
                target: key.id,
            },
        );
        true
    }

    /// Kills sessions whose last pane on their machine just closed (ADR-0028).
    pub(super) fn kill_unreferenced_keys(&mut self, keys: Vec<SessionKey>) {
        for key in keys {
            if self.state.layout.find_pane_by_key(&key).is_some() {
                continue;
            }
            let running = self
                .state
                .session_by_key(&key)
                .is_some_and(|s| !s.process.is_exited());
            if !running {
                continue;
            }
            match key.scope {
                MachineScope::Local => self.send_kill_session(key.id),
                MachineScope::Remote(_) => {
                    #[cfg(test)]
                    self.sent_remote_kills.borrow_mut().push(key.clone());
                    let scope = key.scope.clone();
                    self.send_to_scope(&scope, BackendCommand::Kill { target: key.id });
                }
            }
        }
    }

    pub(super) fn keys_in_scope(scope: &MachineScope, ids: Vec<String>) -> Vec<SessionKey> {
        ids.into_iter()
            .map(|id| SessionKey::new(scope.clone(), id))
            .collect()
    }

    /// Makes a local Space active before mounting a local session into a new tab.
    pub(super) fn ensure_local_space_active(&mut self) {
        if self.state.layout.active_space().scope().is_local() {
            return;
        }
        let local = self
            .state
            .layout
            .spaces
            .iter()
            .position(|space| space.scope().is_local());
        match local {
            Some(index) => {
                self.state.layout.select_space(index);
            }
            None => {
                let (_, pane_id) = self.state.layout.create_space(String::new(), None, None);
                self.panes.entry(pane_id).or_default();
            }
        }
    }

    pub(super) fn reconcile_remote_links(&mut self) {
        let aliases = self.state.layout.remote_aliases();
        self.remote.reconcile(aliases.iter().map(String::as_str));
        self.remote.refresh_due();
    }

    pub(super) fn drain_remote_events(&mut self) -> bool {
        let events = self.remote.drain();
        let changed = !events.is_empty();
        for (alias, event) in events {
            let scope = MachineScope::remote(&alias);
            if self.pane_event_in_scope(&scope, &event) {
                self.handle_remote_event(&alias, event);
            }
        }
        changed
    }

    pub(super) fn handle_remote_event(&mut self, alias: &str, event: BackendEvent) {
        let scope = MachineScope::remote(alias);
        match event {
            BackendEvent::Connected(true) => {
                self.state.status_banner = Some(format!("Connected to {alias}"));
                self.sync_pane_attachments();
            }
            BackendEvent::Connected(false) => {
                self.forget_scope_streams(&scope);
                self.state.status_banner = Some(format!(
                    "{alias} disconnected — reconnecting; remote sessions keep running"
                ));
            }
            BackendEvent::SessionsReplaced(sessions) => {
                let dismissed = self.state.layout.dismissed_sidebar_sessions.len();
                let cleared = self.state.apply_remote_sessions(alias, sessions);
                if dismissed != self.state.layout.dismissed_sidebar_sessions.len() {
                    self.save_layout();
                }
                self.reset_cleared_panes(&scope, cleared);
                self.sync_pane_attachments();
            }
            BackendEvent::DaemonEvent(event) => {
                let cleared = self.state.apply_remote_event(alias, &event);
                self.reset_cleared_panes(&scope, cleared);
            }
            BackendEvent::PaneSpawned { pane_id, session } => {
                self.apply_pane_spawned(pane_id, *session, scope);
            }
            other => self.handle_remote_pane_event(alias, other),
        }
    }

    fn handle_remote_pane_event(&mut self, alias: &str, event: BackendEvent) {
        match event {
            BackendEvent::PaneSpawnFailed { pane_id, message } => {
                self.spawning_panes.remove(&pane_id);
                self.state.status_banner = Some(format!("{alias}: {message}"));
            }
            BackendEvent::PaneSnapshot {
                pane_id,
                session_id,
                bytes,
                scrollback_lines,
            } => self.apply_pane_snapshot(pane_id, &session_id, &bytes, &scrollback_lines),
            BackendEvent::PaneOutput {
                pane_id,
                session_id,
                bytes,
            } => self.apply_pane_output(pane_id, &session_id, &bytes),
            BackendEvent::PaneDetached {
                pane_id,
                session_id,
            } => self.apply_pane_detached(pane_id, &session_id),
            BackendEvent::AttachFailed {
                pane_id,
                target,
                message,
                session_missing,
            } => {
                let live = self.state.live_panes.contains_key(&pane_id);
                let key = SessionKey::remote(alias, &target);
                let bound = self.state.layout.session_key_for_pane(pane_id).as_ref() == Some(&key);
                if session_missing && bound && !live {
                    let cleared = self.state.drop_remote_session(&key);
                    self.reset_cleared_panes(&key.scope, cleared);
                } else {
                    self.apply_attach_failed(pane_id, target, format!("{alias}: {message}"));
                }
            }
            BackendEvent::InputDropped { pane_id, message } => {
                self.note_input_dropped(pane_id, message);
            }
            BackendEvent::Banner(message) | BackendEvent::LinkFailed(message) => {
                self.state.status_banner = Some(message);
            }
            BackendEvent::DaemonVersionChecked(Some(warning)) => {
                self.state.status_banner = Some(warning);
            }
            _ => {}
        }
    }

    fn reset_cleared_panes(&mut self, scope: &MachineScope, cleared: Vec<PaneId>) {
        if cleared.is_empty() {
            return;
        }
        for &pane_id in &cleared {
            if let Some(rt) = self.panes.get_mut(&pane_id) {
                rt.grid.reset();
                rt.pending_attach = None;
            }
            self.clear_pane_interaction(pane_id);
            self.send_to_scope(scope, BackendCommand::DetachPane { pane_id });
        }
        self.drop_closed_panes(&cleared);
        self.save_layout();
    }

    /// Spawns a shell into `pane_id` on the daemon of the pane's Space.
    pub(super) fn spawn_into_pane(
        &mut self,
        pane_id: PaneId,
        cwd: Option<String>,
        size: (u16, u16),
    ) {
        let scope = self.pane_scope(pane_id);
        if let MachineScope::Remote(alias) = &scope {
            self.reconcile_remote_links();
            if let Some(status @ LinkStatus::Unavailable { .. }) = self.remote.status(alias) {
                self.state.status_banner = Some(status.detail(alias));
                return;
            }
        }
        self.spawning_panes.insert(pane_id);
        let (cols, rows) = if size.0 == 0 || size.1 == 0 {
            (DEFAULT_COLS, DEFAULT_ROWS)
        } else {
            size
        };
        self.send_to_scope(
            &scope,
            BackendCommand::SpawnIntoPane {
                pane_id,
                name: None,
                command: Vec::new(),
                cwd,
                cols,
                rows,
            },
        );
    }
}

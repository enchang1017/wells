//! Wires the shared layout client into the desktop view (ADR-0030).

use super::WellsAppView;
use crate::layout_sync::LayoutSync;

impl WellsAppView {
    pub(super) fn enable_layout_sync(&mut self) {
        match LayoutSync::start(self.backend.paths()) {
            Ok(sync) => {
                sync.adopt(&mut self.state.layout);
                self.layout_sync = Some(sync);
            }
            Err(err) => {
                self.state.status_banner = Some(format!("Shared layout unavailable: {err}"));
            }
        }
    }

    pub(super) fn layout_sync_ready(&self) -> bool {
        self.layout_sync
            .as_ref()
            .is_none_or(|sync| sync.has_synced())
    }

    pub(super) fn drain_layout_sync(&mut self) -> bool {
        let Some(sync) = self.layout_sync.as_mut() else {
            return false;
        };
        let poll = sync.poll(&mut self.state.layout);
        sync.publish_if_due(&self.state.layout);
        let mut changed = poll.connection.is_some();
        if let Some(message) = poll.messages.last() {
            self.state.status_banner = Some(message.clone());
            changed = true;
        }
        if !poll.rehomed_sessions.is_empty() {
            self.state.status_banner = Some(format!(
                "Layout merged from another window; kept {} terminal(s) in new tabs",
                poll.rehomed_sessions.len()
            ));
        }
        if poll.layout_changed {
            self.ensure_pane_runtimes();
            self.sync_pane_attachments();
            self.save_layout();
            changed = true;
        }
        changed
    }
}

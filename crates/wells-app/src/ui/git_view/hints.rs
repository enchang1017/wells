use std::time::Instant;

use super::super::{FLASH_BANNER_TTL, WellsAppView};
use super::Pending;

fn confirm_hint(pending: &Pending) -> String {
    format!("{} needs a Confirm click", pending.op().label())
}

impl WellsAppView {
    pub(in crate::ui) fn flash_git(&mut self, text: &str) {
        self.state
            .flash_banner(text, FLASH_BANNER_TTL, Instant::now());
    }

    pub(in crate::ui) fn show_git_outcome(&mut self, outcome: Result<String, String>) {
        match outcome {
            Ok(text) => self.flash_git(&text),
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn show_confirm_hint(&mut self, pending: &Pending) {
        self.state.status_banner = Some(confirm_hint(pending));
    }

    pub(in crate::ui) fn clear_confirm_hint(&mut self, pending: Option<Pending>) {
        let Some(pending) = pending else {
            return;
        };
        if self.state.status_banner.as_deref() == Some(confirm_hint(&pending).as_str()) {
            self.state.status_banner = None;
        }
    }

    pub(in crate::ui) fn drop_git_pending(&mut self) {
        let pending = self.panels.workbench.pending.take();
        self.clear_confirm_hint(pending);
    }
}

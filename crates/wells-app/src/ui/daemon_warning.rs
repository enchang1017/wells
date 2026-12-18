use gpui::{Div, Stateful, div, prelude::*, px, rgb};

use super::WellsAppView;

impl WellsAppView {
    pub(super) fn render_daemon_version_warning(&self, warning: String) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        div()
            .id("daemon-version-warning")
            .flex_none()
            .px_3()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(chrome.accent_amber))
            .bg(rgb(chrome.bg_surface))
            .text_xs()
            .text_color(rgb(chrome.accent_amber))
            .child(div().flex_none().child("⚠"))
            .child(div().flex_1().min_w(px(0.0)).child(warning))
    }
}

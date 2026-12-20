use gpui::{Div, Stateful, div, prelude::*, px, rgb};

use super::WellsAppView;

impl WellsAppView {
    pub(super) fn render_daemon_version_warning(&self, warning: String) -> Stateful<Div> {
        self.render_top_warning("daemon-version-warning", "⚠", warning)
    }

    pub(super) fn render_update_banner(&self, banner: String) -> Stateful<Div> {
        self.render_top_warning("update-banner", "↑", banner)
    }

    fn render_top_warning(
        &self,
        id: &'static str,
        icon: &'static str,
        text: String,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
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
            .child(div().flex_none().child(icon))
            .child(div().flex_1().min_w(px(0.0)).child(text))
    }
}

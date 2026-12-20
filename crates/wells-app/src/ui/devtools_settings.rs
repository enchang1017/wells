//! Settings › Workspace › Dev tools (F57, ADR-0044): turn the Kubernetes and Docker sources on or
//! off. Both are off until the user enables them here, on the Dev Tools page or by action.

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, rgb};

use super::WellsAppView;
use super::team_workspace::button;
use crate::devtools::{DevSource, config_path};

impl WellsAppView {
    pub(super) fn render_devtools_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let mut row = div()
            .id("settings-devtools")
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child("Dev tools (read-only):"),
            );
        for source in DevSource::ALL {
            let enabled = ui.config.enabled(source);
            let mark = if enabled { "✓" } else { "○" };
            row = row.child(
                button(
                    chrome,
                    format!("settings-devtools-{}", source.id()),
                    format!("{mark} {}", source.label()),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.set_devtools_source(source, !enabled, cx) {
                        view.panels.devtools.notice = Some(err);
                    }
                    cx.notify();
                })),
            );
        }
        let path = ui
            .config_dir
            .as_deref()
            .map(|dir| config_path(dir).display().to_string());
        row.when_some(path, |row, path| {
            row.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(format!("Log entries: {path}")),
            )
        })
    }
}

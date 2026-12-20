//! Settings › Workspace › Provider history (F59, ADR-0043): opt in per provider, rescan, forget.

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, rgb};
use wells_core::provider_history::Provider;

use super::WellsAppView;
use super::team_workspace::button;

impl WellsAppView {
    pub(super) fn render_history_import_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.theme();
        let section = div()
            .id("settings-provider-history")
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child("History import (read-only):"),
            );
        section.child(self.render_history_settings_buttons(cx))
    }

    fn history_source_label(&self, provider: Provider) -> String {
        let ui = &self.panels.provider_history;
        let state = ui.index.source(provider);
        let mark = if state.enabled { "✓" } else { "○" };
        if !state.enabled {
            return format!("{mark} {}", provider.label());
        }
        if state.root_missing {
            return format!("{mark} {} (folder not found)", provider.label());
        }
        let count = ui
            .index
            .entries
            .iter()
            .filter(|e| e.provider == provider)
            .count();
        format!("{mark} {} ({count})", provider.label())
    }

    fn history_source_toggles(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div().flex().flex_wrap().items_center().gap_1();
        for provider in Provider::ALL {
            let enabled = self.panels.provider_history.index.enabled(provider);
            row = row.child(
                button(
                    chrome,
                    format!("settings-history-{}", provider.id()),
                    self.history_source_label(provider),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.set_history_source(provider, !enabled, cx) {
                        view.panels.provider_history.notice = Some(err);
                    }
                    cx.notify();
                })),
            );
        }
        row
    }

    fn render_history_settings_buttons(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.provider_history;
        let row = self.history_source_toggles(cx);
        row.when(ui.index.any_enabled(), |row| {
            row.child(
                button(chrome, "settings-history-rescan", "Rescan now")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.start_history_scan(cx);
                        cx.notify();
                    })),
            )
        })
        .child(
            button(chrome, "settings-history-forget", "Forget imported")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Err(err) = view.forget_imported_history() {
                        view.panels.provider_history.notice = Some(err);
                    }
                    cx.notify();
                })),
        )
        .when_some(ui.notice.clone(), |row, notice| {
            row.child(
                div()
                    .id("settings-history-notice")
                    .debug_selector(|| "settings-history-notice".to_owned())
                    .text_xs()
                    .text_color(rgb(chrome.accent_amber))
                    .child(notice),
            )
        })
    }
}

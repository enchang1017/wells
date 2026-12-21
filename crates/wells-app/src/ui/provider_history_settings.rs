//! Settings › Import › Provider history (F59, ADR-0043): opt in per provider, rescan, forget.

use gpui::{AnyElement, Context, Div, Stateful, div, prelude::*};
use wells_core::provider_history::Provider;

use super::WellsAppView;
use super::settings::widgets::{action, group, info_line, row, switch};
use crate::theme::ThemePalette;

impl WellsAppView {
    pub(super) fn render_history_import_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.theme();
        let mut rows = self.history_source_rows(p, cx);
        rows.push(self.history_action_row(p, cx));
        div()
            .id("settings-provider-history")
            .flex()
            .flex_col()
            .gap_2()
            .child(group(p, "Agent history", rows))
            .when_some(
                self.panels.provider_history.notice.clone(),
                |section, text| {
                    section.child(info_line(
                        p,
                        "settings-history-notice",
                        p.text_secondary,
                        text,
                    ))
                },
            )
    }

    fn history_source_description(&self, provider: Provider) -> String {
        let ui = &self.panels.provider_history;
        let state = ui.index.source(provider);
        if !state.enabled {
            return format!(
                "Read {} sessions from this Mac (read-only).",
                provider.label()
            );
        }
        if state.root_missing {
            return "On, but its history folder was not found.".to_owned();
        }
        let count = ui
            .index
            .entries
            .iter()
            .filter(|e| e.provider == provider)
            .count();
        format!("On · {count} sessions imported.")
    }

    fn history_source_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        for provider in Provider::ALL {
            let enabled = self.panels.provider_history.index.enabled(provider);
            let toggle = switch(p, format!("settings-history-{}", provider.id()), enabled)
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.set_history_source(provider, !enabled, cx) {
                        view.panels.provider_history.notice = Some(err);
                    }
                    cx.notify();
                }));
            rows.push(
                row(
                    p,
                    provider.label(),
                    self.history_source_description(provider),
                    toggle,
                )
                .into_any_element(),
            );
        }
        rows
    }

    fn history_action_row(&self, p: ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let any_enabled = self.panels.provider_history.index.any_enabled();
        let buttons =
            div()
                .flex()
                .gap_1()
                .when(any_enabled, |row| {
                    row.child(action(p, "settings-history-rescan", "Rescan now").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.start_history_scan(cx);
                            cx.notify();
                        }),
                    ))
                })
                .child(
                    action(p, "settings-history-forget", "Forget imported").on_click(cx.listener(
                        |view, _, _, cx| {
                            if let Err(err) = view.forget_imported_history() {
                                view.panels.provider_history.notice = Some(err);
                            }
                            cx.notify();
                        },
                    )),
                );
        row(
            p,
            "Imported sessions",
            "Rescan picks up new sessions. Forget clears Wells' index and turns every source off.",
            buttons,
        )
        .into_any_element()
    }
}

//! Placeholder shown where reopened work could not come back, with its recovery choices.

use std::path::Path;

use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, rgb};
use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

use super::WellsAppView;
use super::team_workspace::button;
use crate::backend::BackendCommand;
use crate::closed_tabs::fresh_command;
use crate::layout::{ClosePaneOutcome, PaneId};

impl WellsAppView {
    pub(super) fn restore_start_fresh(&mut self, pane: PaneId) {
        let Some(placeholder) = self.closed_tabs.placeholders.remove(&pane) else {
            return;
        };
        let session = placeholder.session;
        let local = self.pane_scope(pane).is_local();
        let cwd = if local {
            Some(session.effective_cwd().to_owned())
                .filter(|cwd| Path::new(cwd).is_dir())
                .or_else(|| self.state.layout.active_space().default_cwd.clone())
        } else {
            Some(session.cwd.clone())
        };
        let command = if local {
            fresh_command(&session, &self.restore_search_path(), &self.state.registry)
        } else {
            Vec::new()
        };
        let (cols, rows) = self
            .panes
            .get(&pane)
            .map_or((DEFAULT_COLS, DEFAULT_ROWS), |rt| rt.measured);
        if command.is_empty() {
            self.spawn_into_pane(pane, cwd, (cols, rows));
            return;
        }
        self.spawning_panes.insert(pane);
        self.send_for_pane(
            pane,
            BackendCommand::SpawnIntoPane {
                pane_id: pane,
                name: None,
                command,
                cwd,
                cols,
                rows,
            },
        );
    }

    pub(super) fn restore_open_history(&mut self, pane: PaneId) {
        let Some(query) = self
            .closed_tabs
            .placeholders
            .get(&pane)
            .map(|placeholder| placeholder.session.label())
        else {
            return;
        };
        if !self.state.history.open {
            self.toggle_history_drawer();
        }
        self.state.history.clear_query();
        self.state.history.push_str(&query);
    }

    pub(super) fn restore_dismiss(&mut self, pane: PaneId) {
        if self.closed_tabs.placeholders.remove(&pane).is_none() {
            return;
        }
        let shared = self
            .state
            .layout
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .find(|tab| tab.root.contains_pane(pane))
            .is_some_and(|tab| tab.pane_count() > 1);
        if !shared {
            return;
        }
        if let ClosePaneOutcome::ClosedPane { detached, .. } = self.state.layout.close_pane(pane) {
            self.cleanup_detached_panes(detached);
            self.save_layout();
        }
    }

    pub(super) fn render_restore_placeholder(
        &self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let placeholder = self.closed_tabs.placeholders.get(&pane)?;
        let chrome = self.workspace_chrome();
        let session = &placeholder.session;
        let detail = placeholder_detail(session);
        let actions = self.restore_actions(pane, cx);
        Some(
            div()
                .id(SharedString::from(format!(
                    "restore-placeholder-{}",
                    pane.0
                )))
                .debug_selector(move || format!("restore-placeholder-{}", pane.0))
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .max_w(gpui::px(520.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(chrome.text_primary))
                        .child(format!("Could not bring back {}", session.label())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .child(placeholder.reason.message()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child(detail),
                )
                .child(actions),
        )
    }

    fn restore_actions(&self, pane: PaneId, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let history = self.pane_scope(pane).is_local();
        div()
            .flex()
            .flex_row()
            .gap_2()
            .child(
                button(
                    chrome,
                    format!("restore-fresh-{}", pane.0),
                    "Start fresh here",
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.restore_start_fresh(pane);
                    cx.notify();
                })),
            )
            .when(history, |row| {
                row.child(
                    button(
                        chrome,
                        format!("restore-history-{}", pane.0),
                        "Open history (⌘Y)",
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.restore_open_history(pane);
                        cx.notify();
                    })),
                )
            })
            .child(
                button(chrome, format!("restore-dismiss-{}", pane.0), "Dismiss").on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.restore_dismiss(pane);
                        cx.notify();
                    }),
                ),
            )
    }
}

fn placeholder_detail(session: &crate::closed_tabs::ClosedSession) -> String {
    let kind = session
        .agent_kind
        .as_ref()
        .map_or_else(|| "terminal".to_owned(), ToString::to_string);
    format!("{kind} · {}", session.effective_cwd())
}

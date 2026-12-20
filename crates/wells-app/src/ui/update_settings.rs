//! Settings › Workspace › Updates (F50, ADR-0041).

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, px, rgb};
use wells_core::distribution::UpdateMode;

use super::WellsAppView;
use super::team_workspace::button;
use super::updates_ui::UpdateAction;

impl WellsAppView {
    pub(super) fn render_update_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.theme();
        let mut section = div()
            .id("settings-updates")
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(self.update_header()),
            );
        if self.updates.env.is_none() {
            return section.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child("Updates are managed with `wells update` in this window."),
            );
        }
        section = section
            .child(self.render_update_modes(cx))
            .child(self.render_update_network(cx))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(self.update_details()),
            )
            .child(self.render_update_buttons(cx));
        section.when_some(self.updates.notice.clone(), |section, notice| {
            section.child(
                div()
                    .id("settings-update-notice")
                    .debug_selector(|| "settings-update-notice".to_owned())
                    .text_xs()
                    .text_color(rgb(palette.accent_amber))
                    .child(notice),
            )
        })
    }

    fn update_header(&self) -> String {
        let installed = self.updates.status.as_ref().map_or_else(
            || "reading…".to_owned(),
            |status| {
                status
                    .app_version
                    .clone()
                    .or_else(|| status.app_problem.clone())
                    .unwrap_or_default()
            },
        );
        format!(
            "Updates — Wells.app {installed} · this build {}",
            wells_core::BINARY_VERSION
        )
    }

    fn update_details(&self) -> String {
        let settings = &self.updates.settings;
        let feed = settings
            .feed
            .clone()
            .unwrap_or_else(|| "no feed (set with `wells update policy --feed`)".to_owned());
        let previous = self
            .updates
            .status
            .as_ref()
            .and_then(|status| status.previous.as_ref())
            .map_or_else(|| "none".to_owned(), |previous| previous.version.clone());
        format!("Feed: {feed} · rollback copy: {previous}")
    }

    fn render_update_modes(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.theme();
        let mut row = div().flex().flex_wrap().items_center().gap_1();
        for mode in UpdateMode::ALL {
            let active = self.updates.settings.mode == mode;
            let marker = if active { "●" } else { "○" };
            row = row.child(
                button(
                    self.workspace_chrome(),
                    format!("settings-update-mode-{}", mode.id()),
                    format!("{marker} {}", mode.label()),
                )
                .when(active, |choice| {
                    choice
                        .bg(rgb(palette.bg_active))
                        .text_color(rgb(palette.accent))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.set_update_policy(|settings| settings.mode = mode, cx);
                    cx.notify();
                })),
            );
        }
        row
    }

    fn render_update_network(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.updates.settings.allow_network;
        let label = format!(
            "{}  Allow network update checks (privacy: off sends no request)",
            if on { "✓" } else { "○" }
        );
        button(self.workspace_chrome(), "settings-update-network", label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.set_update_policy(
                    |settings| settings.allow_network = !settings.allow_network,
                    cx,
                );
                cx.notify();
            }))
    }

    fn render_update_buttons(&self, cx: &mut Context<Self>) -> Div {
        let has_previous = self
            .updates
            .status
            .as_ref()
            .is_some_and(|status| status.previous.is_some());
        let mut row = div().flex().flex_wrap().gap_1().min_w(px(0.0));
        let actions = [
            (
                UpdateAction::Check,
                "settings-update-check",
                "Check now",
                true,
            ),
            (
                UpdateAction::Apply,
                "settings-update-apply",
                "Install update",
                true,
            ),
            (
                UpdateAction::Rollback,
                "settings-update-rollback",
                "Roll back",
                has_previous,
            ),
        ];
        for (action, id, label, shown) in actions {
            if !shown {
                continue;
            }
            row = row.child(
                button(self.workspace_chrome(), id, label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.run_update_action(action, cx);
                    })),
            );
        }
        row
    }
}

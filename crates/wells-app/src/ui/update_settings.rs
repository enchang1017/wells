//! Settings › Updates (F50, ADR-0041, ADR-0046).

use gpui::{AnyElement, Context, Div, Stateful, div, prelude::*};
use wells_core::distribution::UpdateMode;
use wells_core::update::UpdateSettings;

use super::WellsAppView;
use super::settings::widgets::{
    action, detail_row, group, info_line, primary, row, segment, stacked_row, switch,
};
use super::updates_ui::{UpdateAction, background_summary};
use crate::theme::ThemePalette;

const fn mode_description(mode: UpdateMode) -> &'static str {
    match mode {
        UpdateMode::Manual => "Manual: Wells only checks when you click Check now.",
        UpdateMode::Notify => "Notify: Wells checks in the background and shows a banner.",
        UpdateMode::Automatic => "Automatic: Wells installs new versions when no agent is busy.",
    }
}

impl WellsAppView {
    pub(super) fn render_update_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.theme();
        let page = div().id("settings-updates").flex().flex_col().gap_5();
        if self.updates.env.is_none() {
            return page.child(group(
                p,
                "Version",
                vec![
                    detail_row(p, "This build", wells_core::BINARY_VERSION, None)
                        .into_any_element(),
                    detail_row(p, "Updates", "Run `wells update` from a terminal.", None)
                        .into_any_element(),
                ],
            ));
        }
        let notice_color = if self.updates.notice_warn {
            p.accent_amber
        } else {
            p.text_secondary
        };
        page.when_some(self.updates.notice.clone(), |page, text| {
            page.child(info_line(p, "settings-update-notice", notice_color, text))
        })
        .child(self.render_update_version_group(p, cx))
        .child(self.render_update_policy_group(p, cx))
        .child(self.render_update_details_group(p))
    }

    fn installed_app_version(&self) -> String {
        self.updates.status.as_ref().map_or_else(
            || "Reading…".to_owned(),
            |status| {
                status
                    .app_version
                    .clone()
                    .or_else(|| status.app_problem.clone())
                    .unwrap_or_default()
            },
        )
    }

    fn previous_app_version(&self) -> Option<String> {
        self.updates
            .status
            .as_ref()
            .and_then(|status| status.previous.as_ref())
            .map(|previous| previous.version.clone())
    }

    fn render_update_version_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        group(
            p,
            "Version",
            vec![
                detail_row(p, "Wells.app", self.installed_app_version(), None).into_any_element(),
                detail_row(p, "This build", wells_core::BINARY_VERSION, None).into_any_element(),
                row(
                    p,
                    "Check for updates",
                    "Look for a newer release, install it, or go back to the previous copy.",
                    self.render_update_buttons(p, cx),
                )
                .into_any_element(),
            ],
        )
    }

    fn render_update_policy_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let settings = &self.updates.settings;
        let on = settings.allow_network;
        let network =
            switch(p, "settings-update-network", on).on_click(cx.listener(|view, _, _, cx| {
                view.set_update_policy(
                    |settings| settings.allow_network = !settings.allow_network,
                    cx,
                );
                cx.notify();
            }));
        group(
            p,
            "Policy",
            vec![
                stacked_row(
                    p,
                    "Update mode",
                    mode_description(settings.mode),
                    self.render_update_modes(p, cx),
                )
                .into_any_element(),
                row(
                    p,
                    "Background checks",
                    "Check 30 s after launch, then every 6 hours. Off: only Check now.",
                    network,
                )
                .into_any_element(),
            ],
        )
    }

    fn render_update_details_group(&self, p: ThemePalette) -> Div {
        let settings = &self.updates.settings;
        let rows: Vec<AnyElement> = vec![
            detail_row(p, "Feed", update_feed_text(settings), None).into_any_element(),
            detail_row(p, "Background", background_summary(settings), None).into_any_element(),
            detail_row(
                p,
                "Rollback copy",
                self.previous_app_version()
                    .unwrap_or_else(|| "None".to_owned()),
                None,
            )
            .into_any_element(),
        ];
        group(p, "Details", rows)
    }

    fn render_update_modes(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().flex_wrap().gap_1();
        for mode in UpdateMode::ALL {
            let active = self.updates.settings.mode == mode;
            row = row.child(
                segment(
                    p,
                    format!("settings-update-mode-{}", mode.id()),
                    mode.label(),
                    active,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.set_update_policy(|settings| settings.mode = mode, cx);
                    cx.notify();
                })),
            );
        }
        row
    }

    fn render_update_buttons(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let has_previous = self.previous_app_version().is_some();
        div()
            .flex()
            .gap_1()
            .child(
                primary(p, "settings-update-check", "Check now").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.run_update_action(UpdateAction::Check, cx);
                    },
                )),
            )
            .child(action(p, "settings-update-apply", "Install").on_click(
                cx.listener(|view, _, _, cx| view.run_update_action(UpdateAction::Apply, cx)),
            ))
            .when(has_previous, |row| {
                row.child(action(p, "settings-update-rollback", "Roll back").on_click(
                    cx.listener(|view, _, _, cx| {
                        view.run_update_action(UpdateAction::Rollback, cx)
                    }),
                ))
            })
    }
}

pub(super) fn update_feed_text(settings: &UpdateSettings) -> String {
    if settings.uses_default_feed() {
        format!(
            "{} (default: latest GitHub release)",
            settings.effective_feed()
        )
    } else {
        settings.effective_feed().to_string()
    }
}

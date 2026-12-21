use gpui::{AnyElement, Context, Div, FontWeight, Stateful, div, prelude::*, px, rgb};

use super::super::{WellsAppView, with_hit_target};
use super::widgets::{action, notice};
use crate::keymap::{ActionRegistry, ActionSpec};
use crate::theme::ThemePalette;

const SLOT_W: f32 = 26.0;

impl WellsAppView {
    pub(super) fn render_shortcuts_page(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut top = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_6()
            .pt_4()
            .pb_3();
        if let Some(warning) = &self.keymap_warning {
            let detail = warning
                .details
                .first()
                .cloned()
                .unwrap_or_else(|| "Defaults remain active.".to_owned());
            top = top.child(notice(
                p,
                "settings-keymap-warning",
                p.accent_amber,
                warning.summary.clone(),
                Some(detail),
            ));
        }
        if let Some(conflicts) = self.conflict_notice(p) {
            top = top.child(conflicts);
        }
        top = top.child(self.render_keymap_filter(p, cx));
        let hint = if self.settings_recording_action.is_some() {
            "Press the new shortcut · Backspace unbinds · Esc cancels"
        } else {
            "Click a shortcut to rebind it · Type to filter · Esc closes Settings"
        };
        vec![
            top.into_any_element(),
            self.render_keymap_list(p, cx).into_any_element(),
            div()
                .flex_none()
                .px_6()
                .py_2()
                .border_t_1()
                .border_color(rgb(p.border))
                .text_xs()
                .text_color(rgb(p.text_muted))
                .child(hint)
                .into_any_element(),
        ]
    }

    fn conflict_notice(&self, p: ThemePalette) -> Option<Stateful<Div>> {
        let conflicts = self.keymap.conflicts();
        if conflicts.is_empty() {
            return None;
        }
        let summary = conflicts
            .iter()
            .take(3)
            .map(|c| {
                let names: Vec<String> = c
                    .actions
                    .iter()
                    .map(|a| format!("{} ({})", a.title, a.context.label()))
                    .collect();
                format!("{}: {}", c.chord.display_badge(), names.join(" vs "))
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let count = conflicts.len();
        Some(notice(
            p,
            "settings-keymap-conflicts",
            p.accent_red,
            format!(
                "Shortcut conflict detected ({count} overlapping chord{})",
                if count == 1 { "" } else { "s" }
            ),
            Some(summary),
        ))
    }

    fn render_keymap_filter(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let filter = self.settings_keymap_filter.clone();
        let field = div()
            .id("settings-keymap-filter")
            .debug_selector(|| "settings-keymap-filter".to_owned())
            .flex_1()
            .min_w(px(0.0))
            .px_3()
            .py(px(6.0))
            .rounded_md()
            .bg(rgb(p.bg_input))
            .border_1()
            .border_color(rgb(p.border))
            .text_sm()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(rgb(if filter.is_empty() {
                p.text_muted
            } else {
                p.text_primary
            }))
            .child(if filter.is_empty() {
                "Filter by action, context, or key…".to_owned()
            } else {
                format!("{filter}▏")
            });
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(with_hit_target(field, "settings-keymap-filter"))
            .child(
                action(p, "settings-keymap-reset", "Reset Defaults").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.reset_all_keymaps();
                        cx.notify();
                    },
                )),
            )
    }

    fn render_keymap_list(&self, p: ThemePalette, cx: &mut Context<Self>) -> Stateful<Div> {
        let specs = ActionRegistry::search(&self.keymap, &self.settings_keymap_filter);
        let mut card = div()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.bg_surface));
        if specs.is_empty() {
            card = card.child(
                div()
                    .px_4()
                    .py_3()
                    .text_sm()
                    .text_color(rgb(p.text_secondary))
                    .child("No shortcuts match this filter."),
            );
        }
        let conflicting = self.keymap.conflicting_action_ids();
        for (index, spec) in specs.into_iter().enumerate() {
            let conflict = conflicting.contains(spec.id);
            card = card.child(self.render_shortcut_row(p, spec, (index > 0, conflict), cx));
        }
        div()
            .id("settings-keymap-list")
            .debug_selector(|| "settings-keymap-list".to_owned())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.settings_keymap_scroll)
            .child(div().px_6().pb_4().child(card))
    }

    fn render_shortcut_row(
        &self,
        p: ThemePalette,
        spec: &'static ActionSpec,
        (divider, conflict): (bool, bool),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let action_id = spec.id;
        let recording = self.settings_recording_action == Some(action_id);
        let detail = match spec.params_summary() {
            Some(params) => format!("{} · {} ({params})", spec.id, spec.description),
            None => format!("{} · {}", spec.id, spec.description),
        };
        let row = div()
            .id(format!("settings-shortcut-row-{action_id}"))
            .debug_selector(move || format!("settings-shortcut-row-{action_id}"))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_2()
            .when(divider, |row| {
                row.border_t_1().border_color(rgb(p.border_subtle))
            })
            .when(recording, |row| row.bg(rgb(p.bg_active)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(self.shortcut_title(p, spec, conflict))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(detail),
                    ),
            )
            .child(self.shortcut_controls(p, spec, recording, conflict, cx));
        with_hit_target(row, format!("settings-shortcut-row-{action_id}"))
    }

    fn shortcut_title(&self, p: ThemePalette, spec: &'static ActionSpec, conflict: bool) -> Div {
        let custom = self.keymap.is_customized(spec.id);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text_primary))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(spec.title),
            )
            .child(
                div()
                    .flex_none()
                    .px_1()
                    .rounded_sm()
                    .bg(rgb(p.bg_input))
                    .text_xs()
                    .text_color(rgb(p.text_muted))
                    .child(spec.context.label()),
            )
            .when(custom, |title| {
                title.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(p.accent))
                        .child("Custom"),
                )
            })
            .when(conflict, |title| {
                title.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.accent_red))
                        .child("Conflict"),
                )
            })
    }

    fn shortcut_controls(
        &self,
        p: ThemePalette,
        spec: &'static ActionSpec,
        recording: bool,
        conflict: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let action_id = spec.id;
        let badge = self.keymap.badge_for_action(spec.action);
        let label = if recording {
            "Press keys…".to_owned()
        } else {
            badge.clone().unwrap_or_else(|| "Unbound".to_owned())
        };
        let color = if recording {
            p.accent
        } else if conflict {
            p.accent_red
        } else if badge.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        let mut controls = div().flex_none().flex().items_center().gap_1().child(
            action(p, format!("settings-shortcut-bind-{action_id}"), label)
                .min_w(px(72.0))
                .justify_center()
                .border_color(rgb(if recording || conflict {
                    color
                } else {
                    p.border
                }))
                .text_color(rgb(color))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.settings_recording_action =
                        if view.settings_recording_action == Some(action_id) {
                            None
                        } else {
                            Some(action_id)
                        };
                    cx.notify();
                })),
        );
        if badge.is_some() && !recording {
            controls = controls.child(
                action(p, format!("settings-shortcut-unbind-{action_id}"), "×")
                    .w(px(SLOT_W))
                    .justify_center()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_action_binding(action_id, None);
                        cx.notify();
                    })),
            );
        } else {
            controls = controls.child(div().w(px(SLOT_W)));
        }
        if self.keymap.is_customized(action_id) && !recording {
            controls = controls.child(
                action(p, format!("settings-shortcut-reset-{action_id}"), "↺")
                    .w(px(SLOT_W))
                    .justify_center()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.reset_single_action_binding(action_id);
                        cx.notify();
                    })),
            );
        } else {
            controls = controls.child(div().w(px(SLOT_W)));
        }
        controls
    }
}

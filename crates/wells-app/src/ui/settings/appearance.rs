use gpui::{AnyElement, Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::super::WellsAppView;
use super::super::team_workspace::button;
use super::widgets::{action, group, notice, primary, row, segment, stacked_row, switch};
use crate::preferences::{
    AppPreferences, CELL_WIDTH_STEP, FONT_FAMILY_PRESETS, LINE_HEIGHT_STEP, NotificationSound,
};
use crate::terminal::TERMINAL_FONT_ZOOM_STEP_PX;
use crate::theme::{ThemePalette, ThemePreset};

type PrefEdit = fn(&mut AppPreferences);

struct Stepper {
    label: &'static str,
    description: &'static str,
    value: String,
    dec_id: &'static str,
    inc_id: &'static str,
    dec: PrefEdit,
    inc: PrefEdit,
}

impl WellsAppView {
    pub(super) fn render_appearance_page(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut body = Vec::new();
        if let Some(warning) = &self.preferences_warning {
            let detail = warning
                .details
                .first()
                .cloned()
                .unwrap_or_else(|| "Safe defaults remain active until you save.".to_owned());
            body.push(
                notice(
                    p,
                    "settings-prefs-warning",
                    p.accent_amber,
                    warning.summary.clone(),
                    Some(detail),
                )
                .into_any_element(),
            );
        }
        body.push(self.render_theme_group(p, cx).into_any_element());
        body.push(self.render_text_group(p, cx).into_any_element());
        body.push(self.render_scroll_group(p, cx).into_any_element());
        body.push(self.render_alert_group(p, cx).into_any_element());
        vec![
            self.settings_scroll_area(body).into_any_element(),
            self.render_appearance_footer(p, cx).into_any_element(),
        ]
    }

    fn render_theme_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let current = self.prefs_session.active().theme_id;
        let mut tiles = div().flex().flex_wrap().gap_2();
        for preset in ThemePreset::ALL {
            tiles = tiles.child(theme_tile(p, preset, preset == current, cx));
        }
        group(
            p,
            "Theme",
            vec![
                stacked_row(
                    p,
                    "Color theme",
                    format!(
                        "Colors for the workspace and terminal. Current: {}",
                        current.label()
                    ),
                    tiles,
                )
                .into_any_element(),
            ],
        )
    }

    fn render_text_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let draft = self.prefs_session.active();
        let steppers = [
            Stepper {
                label: "Font size",
                description: "Also ⌘+ / ⌘- / ⌘0 while a terminal is focused.",
                value: format!("{:.0} px", draft.font_size_px),
                dec_id: "settings-font-size-dec",
                inc_id: "settings-font-size-inc",
                dec: |p| p.font_size_px -= TERMINAL_FONT_ZOOM_STEP_PX,
                inc: |p| p.font_size_px += TERMINAL_FONT_ZOOM_STEP_PX,
            },
            Stepper {
                label: "Line height",
                description: "Vertical space for each terminal line.",
                value: format!("{:.2}×", draft.line_height_multiplier),
                dec_id: "settings-line-height-dec",
                inc_id: "settings-line-height-inc",
                dec: |p| p.line_height_multiplier -= LINE_HEIGHT_STEP,
                inc: |p| p.line_height_multiplier += LINE_HEIGHT_STEP,
            },
            Stepper {
                label: "Character width",
                description: "Horizontal spacing of each terminal cell.",
                value: format!("{:.2}×", draft.cell_width_scale),
                dec_id: "settings-cell-width-dec",
                inc_id: "settings-cell-width-inc",
                dec: |p| p.cell_width_scale -= CELL_WIDTH_STEP,
                inc: |p| p.cell_width_scale += CELL_WIDTH_STEP,
            },
        ];
        let mut rows = vec![
            stacked_row(
                p,
                "Font",
                format!("Rendering with {}.", self.terminal_font_family),
                self.render_font_list(p, cx),
            )
            .into_any_element(),
        ];
        rows.extend(
            steppers
                .into_iter()
                .map(|stepper| stepper_row(p, stepper, cx).into_any_element()),
        );
        group(p, "Terminal text", rows)
    }

    fn render_font_list(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let draft = self.prefs_session.active();
        let mut list = div()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border_subtle))
            .bg(rgb(p.bg_input))
            .overflow_hidden();
        for (idx, &family) in FONT_FAMILY_PRESETS.iter().enumerate() {
            let selected = draft.font_family.eq_ignore_ascii_case(family);
            list = list.child(font_option(p, idx, family, selected, cx));
        }
        list
    }

    fn render_scroll_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let draft = self.prefs_session.active();
        let speed = Stepper {
            label: "Scroll speed",
            description: "Lines moved per mouse wheel tick.",
            value: format!("{} lines", draft.scroll_lines_per_tick),
            dec_id: "settings-scroll-lines-dec",
            inc_id: "settings-scroll-lines-inc",
            dec: |p| p.scroll_lines_per_tick = p.scroll_lines_per_tick.saturating_sub(1),
            inc: |p| p.scroll_lines_per_tick = p.scroll_lines_per_tick.saturating_add(1),
        };
        group(
            p,
            "Scrolling",
            vec![
                stepper_row(p, speed, cx).into_any_element(),
                pref_switch_row(
                    p,
                    ("settings-natural-scroll", "Natural scrolling"),
                    "Content moves with your fingers, like a trackpad.",
                    draft.natural_scroll,
                    |p| p.natural_scroll = !p.natural_scroll,
                    cx,
                ),
            ],
        )
    }

    fn render_alert_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let draft = self.prefs_session.active();
        let mut sounds = div().flex().flex_wrap().gap_1();
        for preset in NotificationSound::ALL {
            sounds = sounds.child(
                segment(
                    p,
                    format!("settings-sound-{}", preset.id()),
                    preset.label(),
                    draft.sound_preset == preset,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.preview_preference_change(window, |p| {
                        p.sound_preset = preset;
                        p.sound_enabled = preset != NotificationSound::Off;
                    });
                    cx.notify();
                })),
            );
        }
        let switches: [(&'static str, &'static str, &'static str, bool, PrefEdit); 5] = [
            (
                "settings-sound-enabled",
                "Alert sound",
                "Play a sound when an agent needs you or finishes.",
                draft.sound_enabled,
                |p| p.sound_enabled = !p.sound_enabled,
            ),
            (
                "settings-notify-enabled",
                "Desktop notifications",
                "Show macOS notifications for agent events.",
                draft.notifications_enabled,
                |p| p.notifications_enabled = !p.notifications_enabled,
            ),
            (
                "settings-notify-needs-you",
                "When an agent needs you",
                "Notify when an agent is blocked on your input.",
                draft.notify_on_needs_you,
                |p| p.notify_on_needs_you = !p.notify_on_needs_you,
            ),
            (
                "settings-notify-complete",
                "When an agent completes",
                "Notify when an agent finishes its task.",
                draft.notify_on_complete,
                |p| p.notify_on_complete = !p.notify_on_complete,
            ),
            (
                "settings-notify-focused",
                "Even while Wells is focused",
                "Off: notify only when Wells is in the background.",
                draft.notify_when_focused,
                |p| p.notify_when_focused = !p.notify_when_focused,
            ),
        ];
        let mut rows = Vec::new();
        let mut sounds = Some(sounds);
        for (id, label, description, on, edit) in switches {
            rows.push(pref_switch_row(p, (id, label), description, on, edit, cx));
            if let Some(sounds) = sounds.take() {
                rows.push(
                    row(p, "Sound", "Which sound plays for alerts.", sounds).into_any_element(),
                );
            }
        }
        group(p, "Alerts", rows)
    }

    fn render_appearance_footer(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let dirty = self.prefs_session.is_dirty();
        let warn = self.preferences_warning.is_some();
        let (status, color) = if dirty {
            ("Previewing unsaved changes", p.accent)
        } else if warn {
            ("Save to repair preferences.json", p.accent_amber)
        } else {
            ("All changes saved", p.text_muted)
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_6()
            .py_3()
            .border_t_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w(px(0.0))
                    .child(
                        action(p, "settings-prefs-reset", "Reset Defaults").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.reset_preferences_draft(window);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(rgb(color))
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        action(p, "settings-prefs-cancel", "Cancel").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.cancel_preferences_and_close(window);
                                view.focus_handle.focus(window, cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        primary(p, "settings-prefs-save", "Save").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.save_preferences_and_close(window);
                                view.focus_handle.focus(window, cx);
                                cx.notify();
                            },
                        )),
                    ),
            )
    }
}

fn theme_tile(
    p: ThemePalette,
    preset: ThemePreset,
    selected: bool,
    cx: &mut Context<WellsAppView>,
) -> Stateful<Div> {
    let swatch = preset.palette();
    let preview = div()
        .h(px(36.0))
        .rounded_sm()
        .bg(rgb(swatch.terminal_bg))
        .border_1()
        .border_color(rgb(swatch.border))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .px_2()
        .child(
            div()
                .w(px(42.0))
                .h(px(4.0))
                .rounded_sm()
                .bg(rgb(swatch.accent)),
        )
        .child(
            div()
                .w(px(64.0))
                .h(px(4.0))
                .rounded_sm()
                .bg(rgb(swatch.terminal_fg)),
        )
        .child(
            div()
                .w(px(30.0))
                .h(px(4.0))
                .rounded_sm()
                .bg(rgb(swatch.text_muted)),
        );
    button(
        p,
        format!("settings-theme-{}", preset.id()),
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(preview)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(preset.label())
                    .when(selected, |label| {
                        label.child(div().text_color(rgb(p.accent)).child("✓"))
                    }),
            ),
    )
    .w(px(104.0))
    .p(px(6.0))
    .border_1()
    .border_color(rgb(if selected { p.accent } else { p.border }))
    .bg(rgb(if selected { p.bg_active } else { p.bg_input }))
    .text_color(rgb(if selected {
        p.text_primary
    } else {
        p.text_secondary
    }))
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(cx.listener(move |view, _, window, cx| {
        view.preview_preference_change(window, |p| p.theme_id = preset);
        cx.notify();
    }))
}

fn font_option(
    p: ThemePalette,
    idx: usize,
    family: &'static str,
    selected: bool,
    cx: &mut Context<WellsAppView>,
) -> Stateful<Div> {
    button(
        p,
        format!("settings-font-preset-{idx}"),
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(div().font_family(family).child(family))
            .child(
                div()
                    .text_color(rgb(if selected { p.accent } else { p.bg_input }))
                    .child("✓"),
            ),
    )
    .w_full()
    .rounded_none()
    .px_3()
    .py(px(6.0))
    .when(selected, |option| {
        option
            .bg(rgb(p.bg_active))
            .text_color(rgb(p.text_primary))
            .font_weight(FontWeight::MEDIUM)
    })
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(cx.listener(move |view, _, window, cx| {
        view.preview_preference_change(window, |p| p.font_family = family.to_owned());
        cx.notify();
    }))
}

fn stepper_row(p: ThemePalette, stepper: Stepper, cx: &mut Context<WellsAppView>) -> Div {
    let Stepper {
        label,
        description,
        value,
        dec_id,
        inc_id,
        dec,
        inc,
    } = stepper;
    let control = div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            action(p, dec_id, "−").on_click(cx.listener(move |view, _, window, cx| {
                view.preview_preference_change(window, dec);
                cx.notify();
            })),
        )
        .child(
            div()
                .w(px(72.0))
                .text_center()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text_primary))
                .child(value),
        )
        .child(
            action(p, inc_id, "+").on_click(cx.listener(move |view, _, window, cx| {
                view.preview_preference_change(window, inc);
                cx.notify();
            })),
        );
    row(p, label, description, control)
}

fn pref_switch_row(
    p: ThemePalette,
    (id, label): (&'static str, &'static str),
    description: &'static str,
    on: bool,
    edit: PrefEdit,
    cx: &mut Context<WellsAppView>,
) -> AnyElement {
    row(
        p,
        label,
        description,
        switch(p, id, on).on_click(cx.listener(move |view, _, window, cx| {
            view.preview_preference_change(window, edit);
            cx.notify();
        })),
    )
    .into_any_element()
}

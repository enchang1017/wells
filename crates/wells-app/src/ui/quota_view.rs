use gpui::{
    Context, Div, FontWeight, MouseButton, SharedString, Stateful, div, prelude::*, px, relative,
    rgb,
};
use wells_core::quota::QuotaSource;

use super::quota_ui::{UsageRow, UsageTone, UsageWindowRow};
use super::team_workspace::ellipsis;
use super::{ThemePalette, WellsAppView, brand, with_hit_target};

const ROW_INDENT_PX: f32 = 20.0;
const SMALL_TEXT_PX: f32 = 11.0;

fn percent_text(remaining: f64) -> String {
    format!("{:.0}%", remaining.clamp(0.0, 100.0))
}

fn window_line(p: ThemePalette, row: &UsageRow, window: &UsageWindowRow) -> Div {
    let selector = format!(
        "sidebar-usage-{}-{}-{}",
        row.provider.id(),
        window.label,
        window.tone.id()
    );
    let color = window.tone.color(p);
    let fill = (window.remaining / 100.0).clamp(0.0, 1.0) as f32;
    let bar = div()
        .flex_1()
        .min_w(px(24.0))
        .h(px(4.0))
        .rounded_full()
        .bg(rgb(p.border))
        .child(
            div()
                .h_full()
                .w(relative(fill))
                .rounded_full()
                .bg(rgb(color)),
        );
    let line = div()
        .flex()
        .items_center()
        .gap_1p5()
        .pl(px(ROW_INDENT_PX))
        .text_size(px(SMALL_TEXT_PX))
        .child(
            div()
                .flex_none()
                .w(px(30.0))
                .text_color(rgb(p.text_muted))
                .child(window.label.clone()),
        )
        .child(bar)
        .child(
            div()
                .flex_none()
                .w(px(30.0))
                .text_right()
                .text_color(rgb(color))
                .child(percent_text(window.remaining)),
        )
        .child(
            div()
                .flex_none()
                .w(px(44.0))
                .text_right()
                .whitespace_nowrap()
                .text_color(rgb(p.text_muted))
                .child(window.countdown.clone().unwrap_or_default()),
        );
    with_hit_target(line, selector)
}

fn source_text(row: &UsageRow) -> String {
    match row.source {
        Some(QuotaSource::Local) => "This Mac (CLI logs)".to_owned(),
        Some(QuotaSource::Api) => "Official usage API".to_owned(),
        None => "No data yet".to_owned(),
    }
}

fn details(p: ThemePalette, row: &UsageRow) -> Div {
    let mut lines = vec![format!("Source: {}", source_text(row))];
    if let Some(age) = &row.age {
        lines.push(format!("Updated {age}"));
    }
    if let Some(plan) = &row.plan {
        lines.push(format!("Plan: {plan}"));
    }
    if row.stale {
        lines.push("Stale: the CLI has not reported recently.".to_owned());
    }
    if row.windows.is_empty() {
        lines.push("Turn on official usage in Settings › Usage.".to_owned());
    }
    let selector = format!("sidebar-usage-{}-details", row.provider.id());
    with_hit_target(
        div()
            .pl(px(ROW_INDENT_PX))
            .pt(px(2.0))
            .flex()
            .flex_col()
            .text_size(px(SMALL_TEXT_PX))
            .text_color(rgb(p.text_muted))
            .children(lines),
        selector,
    )
}

fn row_title(p: ThemePalette, row: &UsageRow) -> Div {
    let trailing = match (&row.note, &row.age) {
        (Some(note), _) => note.clone(),
        (None, Some(age)) => age.clone(),
        (None, None) => "No data".to_owned(),
    };
    let name_color = if row.tone() == UsageTone::Muted {
        p.text_muted
    } else {
        p.text_secondary
    };
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .min_w(px(0.0))
        .child(brand::icon(&row.provider.agent_kind(), 14.0))
        .child(
            ellipsis(row.provider.label().to_owned())
                .flex_1()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(name_color)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(SMALL_TEXT_PX))
                .text_color(rgb(if row.note.is_some() {
                    p.accent_amber
                } else {
                    p.text_muted
                }))
                .child(trailing),
        )
}

fn collapsed_summary(p: ThemePalette, rows: &[UsageRow]) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(10.0))
        .gap_y(px(4.0))
        .px_1p5()
        .children(rows.iter().filter_map(|row| {
            let remaining = row.lowest_remaining()?;
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(brand::icon(&row.provider.agent_kind(), 12.0))
                    .child(
                        div()
                            .text_size(px(SMALL_TEXT_PX))
                            .text_color(rgb(row.tone().color(p)))
                            .child(percent_text(remaining)),
                    ),
            )
        }))
}

impl WellsAppView {
    pub(super) fn render_usage_block(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let rows = self.quota.rows();
        if rows.is_empty() {
            return None;
        }
        let p = self.workspace_chrome();
        let collapsed = self.quota.settings.collapsed;
        let block = div()
            .id("sidebar-usage")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px_2()
            .pt_1p5()
            .pb_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .child(self.usage_header(p, collapsed, cx))
            .when(collapsed, |block| block.child(collapsed_summary(p, &rows)))
            .when(!collapsed, |block| {
                block.children(rows.iter().map(|row| self.usage_row(p, row, cx)))
            });
        Some(with_hit_target(
            block,
            if collapsed {
                "sidebar-usage-collapsed"
            } else {
                "sidebar-usage"
            },
        ))
    }

    fn usage_header(
        &self,
        p: ThemePalette,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let header = div()
            .id("sidebar-usage-toggle")
            .debug_selector(|| "sidebar-usage-toggle".to_owned())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_1p5()
            .py(px(3.0))
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.bg_hover)))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text_muted))
                    .child("USAGE"),
            )
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(rgb(p.text_muted))
                    .child(if collapsed { "▸" } else { "▾" }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.toggle_usage_collapsed();
                cx.notify();
            }));
        with_hit_target(header, "sidebar-usage-toggle")
    }

    fn usage_row(&self, p: ThemePalette, row: &UsageRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let provider = row.provider;
        let selector = format!("sidebar-usage-{}-{}", provider.id(), row.tone().id());
        let expanded = self.quota.expanded == Some(provider);
        let item = div()
            .id(SharedString::from(format!(
                "sidebar-usage-{}",
                provider.id()
            )))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .px_1p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.bg_hover)))
            .child(row_title(p, row))
            .children(row.windows.iter().map(|w| window_line(p, row, w)))
            .when(expanded, |item| item.child(details(p, row)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_usage_details(provider);
                cx.notify();
            }));
        with_hit_target(item, selector)
    }
}

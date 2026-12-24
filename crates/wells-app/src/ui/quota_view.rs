use gpui::{
    Context, Div, FontWeight, MouseButton, SharedString, Stateful, div, prelude::*, px, relative,
    rgb,
};
use wells_core::quota::QuotaSource;

use super::quota_ui::{UsageRow, UsageWindowRow};
use super::{ThemePalette, WellsAppView, brand, with_hit_target};

const SMALL_TEXT_PX: f32 = 11.0;
const LEAD_W_PX: f32 = 28.0;
const PERCENT_W_PX: f32 = 30.0;
const MISSING: &str = "–";

pub(super) fn percent_text(remaining: f64) -> String {
    format!("{:.0}%", remaining.clamp(0.0, 100.0))
}

pub(super) fn cell_text(window: Option<&UsageWindowRow>) -> String {
    window.map_or_else(|| MISSING.to_owned(), |w| percent_text(w.remaining))
}

fn cell_selector(row: &UsageRow, slot: &str, window: Option<&UsageWindowRow>) -> String {
    match window {
        Some(w) => format!(
            "sidebar-usage-{}-{}-{}",
            row.provider.id(),
            w.label,
            w.tone.id()
        ),
        None => format!("sidebar-usage-{}-{slot}-none", row.provider.id()),
    }
}

fn bar(p: ThemePalette, fill: f32, color: u32) -> Div {
    div()
        .flex_1()
        .min_w(px(16.0))
        .h(px(3.0))
        .rounded_full()
        .bg(rgb(p.border))
        .child(
            div()
                .h_full()
                .w(relative(fill))
                .rounded_full()
                .bg(rgb(color)),
        )
}

fn cell(p: ThemePalette, row: &UsageRow, slot: &str, window: Option<&UsageWindowRow>) -> Div {
    let color = window.map_or(p.text_muted, |w| w.tone.color(p));
    let fill = window.map_or(0.0, |w| (w.remaining / 100.0).clamp(0.0, 1.0) as f32);
    let content = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap_1()
        .child(bar(p, fill, color))
        .child(
            div()
                .flex_none()
                .w(px(PERCENT_W_PX))
                .text_right()
                .text_size(px(SMALL_TEXT_PX))
                .text_color(rgb(color))
                .child(cell_text(window)),
        );
    with_hit_target(content, cell_selector(row, slot, window))
}

fn lead(p: ThemePalette, row: &UsageRow) -> Div {
    let marker = row.note.as_ref().map(|_| {
        with_hit_target(
            div()
                .text_size(px(SMALL_TEXT_PX))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(p.accent_amber))
                .child("!"),
            format!("sidebar-usage-{}-warning", row.provider.id()),
        )
    });
    div()
        .flex_none()
        .w(px(LEAD_W_PX))
        .flex()
        .items_center()
        .gap(px(3.0))
        .opacity(if row.stale { 0.6 } else { 1.0 })
        .child(brand::icon(&row.provider.agent_kind(), 14.0))
        .children(marker)
}

fn column_headers(p: ThemePalette) -> Div {
    let heading = |text: &'static str| {
        div()
            .flex_1()
            .min_w(px(0.0))
            .text_size(px(SMALL_TEXT_PX))
            .text_color(rgb(p.text_muted))
            .child(text)
    };
    with_hit_target(
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_1p5()
            .child(div().flex_none().w(px(LEAD_W_PX)))
            .child(heading("5h"))
            .child(heading("week")),
        "sidebar-usage-columns",
    )
}

fn source_text(row: &UsageRow) -> String {
    match row.source {
        Some(QuotaSource::Local) => "This Mac (CLI logs)".to_owned(),
        Some(QuotaSource::Api) => "Official usage API".to_owned(),
        None => "No data yet".to_owned(),
    }
}

fn window_detail(window: &UsageWindowRow) -> String {
    let left = format!("{}: {} left", window.label, percent_text(window.remaining));
    match &window.countdown {
        Some(reset) if reset == "reset" => format!("{left} · reset"),
        Some(countdown) => format!("{left} · resets in {countdown}"),
        None => left,
    }
}

fn detail_lines(row: &UsageRow) -> Vec<String> {
    let mut lines: Vec<String> = row.windows.iter().map(window_detail).collect();
    lines.push(format!("Source: {}", source_text(row)));
    if let Some(age) = &row.age {
        lines.push(format!("Updated {age}"));
    }
    if let Some(plan) = &row.plan {
        lines.push(format!("Plan: {plan}"));
    }
    if row.stale {
        lines.push("Stale: the CLI has not reported recently.".to_owned());
    }
    lines
}

fn details(p: ThemePalette, row: &UsageRow) -> Div {
    let selector = format!("sidebar-usage-{}-details", row.provider.id());
    let error = row.note.as_ref().map(|note| {
        div()
            .text_color(rgb(p.accent_amber))
            .child(format!("Error: {note}"))
    });
    with_hit_target(
        div()
            .pl(px(LEAD_W_PX + 8.0))
            .pt(px(2.0))
            .flex()
            .flex_col()
            .text_size(px(SMALL_TEXT_PX))
            .text_color(rgb(p.text_muted))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.provider.label()),
            )
            .children(error)
            .children(detail_lines(row)),
        selector,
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
            .gap(px(1.0))
            .px_2()
            .pt_1p5()
            .pb_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .child(self.usage_header(p, collapsed, cx))
            .when(collapsed, |block| block.child(collapsed_summary(p, &rows)))
            .when(!collapsed, |block| {
                block
                    .child(column_headers(p))
                    .children(rows.iter().map(|row| self.usage_row(p, row, cx)))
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
        let line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(lead(p, row))
            .child(cell(p, row, "5h", row.short_window()))
            .child(cell(p, row, "7d", row.long_window()));
        let item = div()
            .id(SharedString::from(format!(
                "sidebar-usage-{}",
                provider.id()
            )))
            .flex()
            .flex_col()
            .px_1p5()
            .py(px(3.0))
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.bg_hover)))
            .when(expanded, |item| item.bg(rgb(p.bg_hover)))
            .child(line)
            .when(expanded, |item| item.child(details(p, row)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_usage_details(provider);
                cx.notify();
            }));
        with_hit_target(item, selector)
    }
}

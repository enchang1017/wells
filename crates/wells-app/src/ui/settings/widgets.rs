use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, MouseButton, SharedString, Stateful, div,
    prelude::*, px, rgb,
};

use super::super::team_workspace::button;
use super::super::{WellsAppView, with_hit_target};
use crate::theme::ThemePalette;

pub(in crate::ui) const ROW_MIN_H: f32 = 52.0;

pub(in crate::ui) fn page_header(
    p: ThemePalette,
    selector: String,
    title: &str,
    description: &str,
) -> Div {
    let header = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text_primary))
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgb(p.text_muted))
                .child(description.to_owned()),
        );
    with_hit_target(header, selector)
}

pub(in crate::ui) fn group(p: ThemePalette, title: &str, rows: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text_secondary))
                .child(title.to_owned()),
        )
        .child(card(p, rows))
}

pub(in crate::ui) fn card(p: ThemePalette, rows: Vec<AnyElement>) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.bg_surface));
    for (index, row) in rows.into_iter().enumerate() {
        card = card.child(
            div()
                .when(index > 0, |cell| {
                    cell.border_t_1().border_color(rgb(p.border_subtle))
                })
                .child(row),
        );
    }
    card
}

fn text_block(p: ThemePalette, label: SharedString, description: SharedString) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text_primary))
                .child(label),
        )
        .when(!description.is_empty(), |block| {
            block.child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text_muted))
                    .child(description),
            )
        })
}

pub(in crate::ui) fn row(
    p: ThemePalette,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .px_4()
        .py_2()
        .min_h(px(ROW_MIN_H))
        .child(text_block(p, label.into(), description.into()))
        .child(
            div()
                .flex_none()
                .max_w(px(320.0))
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap_1()
                .child(control),
        )
}

pub(in crate::ui) fn stacked_row(
    p: ThemePalette,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .py_3()
        .child(text_block(p, label.into(), description.into()))
        .child(control)
}

pub(in crate::ui) fn detail_row(
    p: ThemePalette,
    label: &str,
    value: impl Into<SharedString>,
    trailing: Option<AnyElement>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_4()
        .px_4()
        .py_2()
        .child(
            div()
                .flex_none()
                .w(px(112.0))
                .text_xs()
                .text_color(rgb(p.text_muted))
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_xs()
                .text_color(rgb(p.text_secondary))
                .child(value.into()),
        )
        .when_some(trailing, |row, trailing| row.child(trailing))
}

pub(in crate::ui) fn copy_button(
    p: ThemePalette,
    id: impl Into<SharedString>,
    text: String,
    cx: &mut Context<WellsAppView>,
) -> AnyElement {
    action(p, id, "Copy")
        .on_click(cx.listener(move |view, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            view.state.status_banner = Some("Copied to the clipboard".to_owned());
            cx.notify();
        }))
        .into_any_element()
}

pub(in crate::ui) fn switch(
    p: ThemePalette,
    id: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.to_string();
    let target = id.to_string();
    let track = div()
        .w(px(34.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .flex()
        .items_center()
        .when(on, |track| track.justify_end())
        .bg(rgb(if on { p.accent } else { p.border }))
        .child(div().size(px(16.0)).rounded_full().bg(rgb(if on {
            p.bg_elevated
        } else {
            p.text_muted
        })));
    with_hit_target(
        div()
            .id(id)
            .debug_selector(move || selector.clone())
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .child(
                div()
                    .w(px(24.0))
                    .text_xs()
                    .text_right()
                    .text_color(rgb(if on { p.text_primary } else { p.text_muted }))
                    .child(if on { "On" } else { "Off" }),
            )
            .child(track)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        target,
    )
}

pub(in crate::ui) fn segment(
    p: ThemePalette,
    id: impl Into<SharedString>,
    label: impl IntoElement,
    selected: bool,
) -> Stateful<Div> {
    button(p, id, label)
        .border_1()
        .border_color(rgb(if selected { p.accent } else { p.border }))
        .bg(rgb(if selected { p.bg_active } else { p.bg_input }))
        .text_color(rgb(if selected {
            p.text_primary
        } else {
            p.text_secondary
        }))
        .when(selected, |chip| chip.font_weight(FontWeight::MEDIUM))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(in crate::ui) fn action(
    p: ThemePalette,
    id: impl Into<SharedString>,
    label: impl IntoElement,
) -> Stateful<Div> {
    button(p, id, label)
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.bg_input))
        .text_color(rgb(p.text_primary))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(in crate::ui) fn primary(
    p: ThemePalette,
    id: impl Into<SharedString>,
    label: impl IntoElement,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.to_string();
    let target = id.to_string();
    with_hit_target(
        div()
            .id(id)
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .flex_none()
            .rounded_md()
            .px_2()
            .py_1()
            .border_1()
            .border_color(rgb(p.accent))
            .bg(rgb(p.accent))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(p.cursor_fg))
            .cursor_pointer()
            .hover(|item| item.opacity(0.85))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(label),
        target,
    )
}

pub(in crate::ui) fn status_text(color: u32, text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(color)).child(text.into())
}

pub(in crate::ui) fn notice(
    p: ThemePalette,
    id: &'static str,
    color: u32,
    title: impl Into<SharedString>,
    detail: Option<String>,
) -> Stateful<Div> {
    with_hit_target(
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_none()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(p.bg_input))
            .border_1()
            .border_color(rgb(color))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(color))
                    .child(title.into()),
            )
            .when_some(detail, |box_, detail| {
                box_.child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text_secondary))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(detail),
                )
            }),
        id,
    )
}

pub(in crate::ui) fn layout_switch_row(
    p: ThemePalette,
    id: &'static str,
    label: &'static str,
    description: &'static str,
    on: bool,
    cx: &mut Context<WellsAppView>,
    update: fn(&mut WellsAppView),
) -> AnyElement {
    row(
        p,
        label,
        description,
        switch(p, id, on).on_click(cx.listener(move |view, _, _, cx| {
            update(view);
            view.save_layout();
            cx.notify();
        })),
    )
    .into_any_element()
}

pub(in crate::ui) fn short_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && text.starts_with(&home) => {
            format!("~{}", &text[home.len()..])
        }
        _ => text,
    }
}

pub(in crate::ui) fn info_line(
    p: ThemePalette,
    id: &'static str,
    color: u32,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    with_hit_target(
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_none()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(p.bg_input))
            .border_1()
            .border_color(rgb(p.border_subtle))
            .text_xs()
            .text_color(rgb(color))
            .child(text.into()),
        id,
    )
}

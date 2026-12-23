//! Top-bar Space strip: one pill per Space, left of the terminal tabs (ADR-0029).

use gpui::{
    Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, Stateful, div, prelude::*,
    px, rgb, rgba,
};

use super::remote_view::link_dot;
use super::space_scope::display_folder;
use super::team_workspace::{SimpleTooltip, TextTooltip, button};
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::state::SpaceSummary;

const ALL_FOLDERS_LABEL: &str = "Every folder";

fn folder_label(summary: &SpaceSummary) -> String {
    let folder = summary
        .default_cwd
        .as_deref()
        .map(display_folder)
        .unwrap_or_else(|| ALL_FOLDERS_LABEL.to_owned());
    match &summary.machine {
        Some(alias) => format!("@{alias} · {folder}"),
        None => folder,
    }
}

fn count_badge(count: usize, color: u32, fill: u32) -> Div {
    div()
        .flex_none()
        .px(px(5.0))
        .rounded_full()
        .bg(rgba(fill))
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(color))
        .child(count.to_string())
}

fn status_badge(chrome: ThemePalette, summary: &SpaceSummary) -> Option<Div> {
    if summary.needs_you_count > 0 {
        return Some(count_badge(
            summary.needs_you_count,
            chrome.accent_amber,
            0xF59E0B2A,
        ));
    }
    if summary.unread_done_count > 0 {
        return Some(count_badge(
            summary.unread_done_count,
            chrome.accent_emerald,
            0x10B9812A,
        ));
    }
    (summary.working_count > 0).then(|| {
        div()
            .flex_none()
            .size(px(6.0))
            .rounded_full()
            .bg(rgb(chrome.accent))
    })
}

impl WellsAppView {
    pub(super) fn team_folder_hint(&self, cwd: Option<&str>) -> Option<String> {
        let cwd = cwd?;
        let space_folder = self.state.layout.active_space().default_cwd.as_deref();
        let same = space_folder
            .is_some_and(|folder| folder.trim_end_matches('/') == cwd.trim_end_matches('/'));
        (!same).then(|| display_folder(cwd))
    }

    pub(super) fn render_space_strip(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let summaries = self.state.space_summaries();
        let count = summaries.len();
        with_hit_target(
            div()
                .id("space-strip")
                .debug_selector(|| "space-strip".to_owned())
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .pr_2()
                .mr_1()
                .border_r_1()
                .border_color(rgb(chrome.border))
                .children(
                    summaries.into_iter().enumerate().map(|(idx, summary)| {
                        self.render_space_pill(chrome, idx, count, summary, cx)
                    }),
                )
                .child(
                    button(chrome, "space-new-btn", "+")
                        .tooltip(|_, cx| cx.new(|_| SimpleTooltip("New Space")).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.open_create_space_modal(cx);
                            cx.notify();
                        })),
                ),
            "space-strip",
        )
    }

    fn render_space_pill(
        &self,
        chrome: ThemePalette,
        idx: usize,
        count: usize,
        summary: SpaceSummary,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("space-item-{idx}");
        let active = summary.active;
        let badge = status_badge(chrome, &summary);
        let link = self.space_link_hint(summary.machine.as_deref());
        let link_line = link
            .as_ref()
            .map(|(_, detail)| format!("\n{detail}"))
            .unwrap_or_default();
        let tooltip: SharedString = format!(
            "{} · {} — double-click to rename, drag to reorder{link_line}",
            summary.name,
            folder_label(&summary)
        )
        .into();
        let pill = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .flex_none()
            .max_w(px(160.0))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py(px(3.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(if active {
                chrome.accent
            } else {
                chrome.border_subtle
            }))
            .bg(rgb(if active {
                chrome.bg_active
            } else {
                chrome.bg_surface
            }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .tooltip(move |_, cx| cx.new(|_| TextTooltip(tooltip.clone())).into())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle.focus(window, cx);
                    view.select_workspace_space(idx);
                    if event.click_count == 2 {
                        view.dragging_space = None;
                        view.open_rename_space_modal();
                    } else {
                        view.dragging_space = Some(idx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    if let Some(from) = view.dragging_space.take()
                        && from != idx
                        && view.state.layout.reorder_space(from, idx)
                    {
                        view.save_layout();
                        cx.notify();
                    }
                }),
            )
            .when_some(link, |pill, (color, _)| pill.child(link_dot(color)))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if active {
                        chrome.text_primary
                    } else {
                        chrome.text_secondary
                    }))
                    .child(summary.name),
            )
            .when_some(badge, |pill, badge| pill.child(badge))
            .when(active && count > 1, |pill| {
                pill.child(
                    button(chrome, "space-delete-btn", "×")
                        .px_1()
                        .py_0()
                        .tooltip(|_, cx| {
                            cx.new(|_| SimpleTooltip("Close Space (sessions keep running)"))
                                .into()
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.delete_active_space();
                            cx.notify();
                        })),
                )
            });
        with_hit_target(pill, selector)
    }
}

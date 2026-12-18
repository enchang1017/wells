//! Sidebar Space switcher: active Space header with folder and a collapsible list (ADR-0029).

use gpui::{
    Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, Stateful, div, prelude::*,
    px, rgb, rgba,
};

use super::space_scope::display_folder;
use super::team_workspace::{SimpleTooltip, button};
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
        .py(px(1.0))
        .rounded_full()
        .bg(rgba(fill))
        .border_1()
        .border_color(rgb(color))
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

fn name_and_folder(chrome: ThemePalette, name: String, folder: String, strong: bool) -> Div {
    div()
        .min_w(px(0.0))
        .flex_1()
        .flex()
        .flex_col()
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_sm()
                .font_weight(if strong {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(if strong {
                    chrome.text_primary
                } else {
                    chrome.text_secondary
                }))
                .child(name),
        )
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child(folder),
        )
}

impl WellsAppView {
    pub(super) fn team_folder_hint(&self, cwd: Option<&str>) -> Option<String> {
        let cwd = cwd?;
        let space_folder = self.state.layout.active_space().default_cwd.as_deref();
        let same = space_folder
            .is_some_and(|folder| folder.trim_end_matches('/') == cwd.trim_end_matches('/'));
        (!same).then(|| display_folder(cwd))
    }

    pub(super) fn render_space_switcher(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let summaries = self.state.space_summaries();
        let active = summaries.iter().find(|summary| summary.active).cloned();
        let others_need_you: usize = summaries
            .iter()
            .filter(|summary| !summary.active)
            .map(|summary| summary.needs_you_count)
            .sum();
        let open = self.space_menu_open;

        let mut section = div()
            .flex_none()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(chrome.border))
            .child(self.render_space_header(chrome, active, others_need_you, open, cx));
        if open {
            section = section.child(self.render_space_list(chrome, summaries, cx));
        }
        section
    }

    fn render_space_header(
        &self,
        chrome: ThemePalette,
        active: Option<SpaceSummary>,
        others_need_you: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (name, folder) = active
            .as_ref()
            .map(|summary| (summary.name.clone(), folder_label(summary)))
            .unwrap_or_default();
        with_hit_target(
            div()
                .id("space-switcher")
                .debug_selector(|| "space-switcher".to_owned())
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.focus_handle.focus(window, cx);
                        if event.click_count == 2 {
                            view.space_menu_open = false;
                            view.open_rename_space_modal();
                        } else {
                            view.space_menu_open = !view.space_menu_open;
                        }
                        cx.notify();
                    }),
                )
                .child(name_and_folder(chrome, name, folder, true))
                .when(others_need_you > 0, |row| {
                    row.child(count_badge(
                        others_need_you,
                        chrome.accent_amber,
                        0xF59E0B2A,
                    ))
                })
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child(if open { "▴" } else { "▾" }),
                ),
            "space-switcher",
        )
    }

    fn render_space_list(
        &self,
        chrome: ThemePalette,
        summaries: Vec<SpaceSummary>,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = summaries.len();
        div()
            .px_2()
            .pb_2()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .id("workspace-spaces-list")
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(summaries.into_iter().enumerate().map(|(idx, summary)| {
                        self.render_space_row(chrome, idx, count, summary, cx)
                    })),
            )
            .child(
                button(chrome, "space-new-btn", "+ New Space")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.space_menu_open = false;
                        view.open_create_space_modal();
                        cx.notify();
                    })),
            )
    }

    fn render_space_row(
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
        let folder = folder_label(&summary);
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .px_2()
            .py(px(4.0))
            .rounded_md()
            .flex()
            .items_center()
            .gap_1()
            .border_l_2()
            .border_color(rgb(if active {
                chrome.accent
            } else {
                chrome.bg_surface
            }))
            .when(active, |row| row.bg(rgb(chrome.bg_active)))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle.focus(window, cx);
                    view.select_workspace_space(idx);
                    if event.click_count == 2 {
                        view.space_menu_open = false;
                        view.open_rename_space_modal();
                    }
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.select_workspace_space(idx);
                view.space_menu_open = false;
                cx.notify();
            }))
            .child(name_and_folder(chrome, summary.name, folder, active))
            .when_some(badge, |row, badge| row.child(badge))
            .when(active, |row| {
                row.child(self.render_space_actions(chrome, idx, count, cx))
            });
        with_hit_target(row, selector)
    }

    fn render_space_actions(
        &self,
        chrome: ThemePalette,
        idx: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let action = |id: &'static str, label: &'static str, tip: &'static str| {
            button(chrome, id, label)
                .px_1()
                .tooltip(move |_, cx| cx.new(|_| SimpleTooltip(tip)).into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .child(
                action("space-rename-btn", "✎", "Rename (double-click)").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.space_menu_open = false;
                        view.open_rename_space_modal();
                        cx.notify();
                    },
                )),
            )
            .when(idx > 0, |row| {
                row.child(
                    action("space-move-up-btn", "↑", "Move up").on_click(cx.listener(
                        |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.move_active_space(-1);
                            cx.notify();
                        },
                    )),
                )
            })
            .when(idx + 1 < count, |row| {
                row.child(
                    action("space-move-down-btn", "↓", "Move down").on_click(cx.listener(
                        |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.move_active_space(1);
                            cx.notify();
                        },
                    )),
                )
            })
            .when(count > 1, |row| {
                row.child(
                    action(
                        "space-delete-btn",
                        "×",
                        "Close space (sessions keep running)",
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.delete_active_space();
                        cx.notify();
                    })),
                )
            })
    }
}

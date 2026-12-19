//! Sidebar team header: name, folder, add button and the Dashboard / Workflow / Git switcher.

use gpui::{
    Context, Div, FontWeight, Image, SharedString, Stateful, div, img, prelude::*, px, rgb,
};
use std::sync::Arc;

use super::team_model::{Destination, Surface, Team};
use super::team_workspace::{
    DASHBOARD_ICON, SimpleTooltip, TextTooltip, WORKFLOW_ICON, button, ellipsis, status_dot,
};
use super::{ThemePalette, WellsAppView, with_hit_target};

impl WellsAppView {
    pub(super) fn render_team_header(
        &self,
        team: &Team<'_>,
        id: &str,
        expanded: bool,
        unread_done: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let header = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.render_team_title_row(chrome, team, id, expanded, unread_done, cx))
            .children(self.render_team_issue(chrome, team.cwd, id, cx));
        if !expanded {
            return header;
        }
        header.child(
            div()
                .ml(px(18.0))
                .mr_1()
                .flex()
                .rounded_md()
                .border_1()
                .border_color(rgb(chrome.border))
                .overflow_hidden()
                .child(self.render_view_segment(
                    chrome,
                    id,
                    "Dashboard",
                    DASHBOARD_ICON.clone(),
                    Surface::Dashboard(id.to_owned()),
                    false,
                    cx,
                ))
                .child(self.render_view_segment(
                    chrome,
                    id,
                    "Workflow",
                    WORKFLOW_ICON.clone(),
                    Surface::Workflow(id.to_owned()),
                    true,
                    cx,
                ))
                .child(self.render_view_segment(
                    chrome,
                    id,
                    "Git",
                    super::git_view::GIT_ICON.clone(),
                    Surface::Git(id.to_owned()),
                    true,
                    cx,
                )),
        )
    }

    fn render_team_title_row(
        &self,
        chrome: ThemePalette,
        team: &Team<'_>,
        id: &str,
        expanded: bool,
        unread_done: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let toggle_id = id.to_owned();
        let launch_id = id.to_owned();
        let dashboard = Destination::Surface(Surface::Dashboard(id.to_owned()));
        let selected = self.selected_team_id() == Some(id);
        let title: SharedString = format!("{} — open dashboard", team.name).into();
        let toggle = format!("team-toggle-{id}");
        let name_target = format!("sidebar-team-name-{id}");
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(with_hit_target(
                div()
                    .id(SharedString::from(toggle.clone()))
                    .debug_selector({
                        let toggle = toggle.clone();
                        move || toggle.clone()
                    })
                    .w(px(16.0))
                    .flex_none()
                    .text_sm()
                    .text_color(rgb(chrome.text_muted))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        if !view.folded_teams.remove(&toggle_id) {
                            view.folded_teams.insert(toggle_id.clone());
                        }
                        cx.notify();
                    }))
                    .child(if expanded { "▾" } else { "▸" }),
                toggle,
            ))
            .child(with_hit_target(
                ellipsis(team.name.to_owned())
                    .id(SharedString::from(name_target.clone()))
                    .debug_selector({
                        let name_target = name_target.clone();
                        move || name_target.clone()
                    })
                    .flex_none()
                    .max_w(px(130.0))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if selected {
                        chrome.accent
                    } else {
                        chrome.text_primary
                    }))
                    .cursor_pointer()
                    .tooltip(move |_, cx| cx.new(|_| TextTooltip(title.clone())).into())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.select_destination(&dashboard);
                        cx.notify();
                    })),
                name_target,
            ))
            .children(self.render_team_branch(chrome, team, id))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .justify_end()
                    .when_some(self.team_folder_hint(team.cwd), |slot, cwd| {
                        slot.child(ellipsis(cwd).text_xs().text_color(rgb(chrome.text_muted)))
                    }),
            )
            .when(team.needs_attention > 0, |row| {
                row.child(status_dot(chrome.accent_amber))
            })
            .when(team.needs_attention == 0 && unread_done, |row| {
                row.child(status_dot(chrome.accent_emerald))
            })
            .child(
                button(chrome, format!("team-add-{id}"), "+")
                    .size(px(24.0))
                    .justify_center()
                    .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Add teammate")).into())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.open_launcher(Some(launch_id.clone()));
                        cx.notify();
                    })),
            )
    }

    fn render_team_branch(
        &self,
        chrome: ThemePalette,
        team: &Team<'_>,
        id: &str,
    ) -> Option<Stateful<Div>> {
        let branch = self.team_branch(team.cwd)?;
        let selector = format!("team-branch-{id}");
        let tip: SharedString = branch.tracking().into();
        let moved = branch.ahead > 0 || branch.behind > 0;
        Some(with_hit_target(
            ellipsis(branch.label())
                .id(SharedString::from(selector.clone()))
                .flex_none()
                .max_w(px(110.0))
                .text_xs()
                .text_color(rgb(if moved {
                    chrome.accent_amber
                } else {
                    chrome.text_muted
                }))
                .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into()),
            selector,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_view_segment(
        &self,
        chrome: ThemePalette,
        id: &str,
        title: &'static str,
        icon: Arc<Image>,
        surface: Surface,
        divider: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.surface == surface;
        let destination = Destination::Surface(surface);
        let target = format!("team-{title}-{id}");
        with_hit_target(
            div()
                .id(SharedString::from(target.clone()))
                .debug_selector({
                    let target = target.clone();
                    move || target.clone()
                })
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .py(px(3.0))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(divider, |seg| {
                    seg.border_l_1().border_color(rgb(chrome.border))
                })
                .bg(rgb(if selected {
                    chrome.bg_active
                } else {
                    chrome.bg_surface
                }))
                .text_color(rgb(if selected {
                    chrome.accent
                } else {
                    chrome.text_secondary
                }))
                .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.select_destination(&destination);
                    cx.notify();
                }))
                .child(img(icon).size(px(13.0)))
                .child(title),
            target,
        )
    }
}

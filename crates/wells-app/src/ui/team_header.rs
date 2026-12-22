//! Sidebar team header (name, branch and folder, add button) and the Dashboard / Workflow / Git
//! switcher shown in the team view header.

use gpui::{
    Context, Div, FontWeight, Image, SharedString, Stateful, div, img, prelude::*, px, rgb,
};
use std::sync::Arc;

use super::team_model::{Destination, Surface, Team};
use super::team_workspace::{
    DASHBOARD_ICON, SimpleTooltip, TextTooltip, WORKFLOW_ICON, ellipsis, status_dot,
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
        let selected = self.team_view_open(id);
        let group = SharedString::from(format!("team-row-{id}"));
        div()
            .group(group.clone())
            .flex()
            .flex_col()
            .gap(px(1.0))
            .px_1()
            .py_1p5()
            .rounded_md()
            .when(selected, |row| row.bg(rgb(chrome.bg_elevated)))
            .hover(move |row| row.bg(rgb(chrome.bg_hover)))
            .child(self.render_team_title_row(chrome, team, id, expanded, unread_done, group, cx))
            .children(self.render_team_meta(chrome, team, id))
            .children(self.render_team_issue(chrome, team.cwd, id, cx))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_team_title_row(
        &self,
        chrome: ThemePalette,
        team: &Team<'_>,
        id: &str,
        expanded: bool,
        unread_done: bool,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.team_view_open(id);
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(self.render_team_toggle(chrome, id, expanded, cx))
            .child(self.render_team_name(chrome, team, id, selected, cx))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(team.running.to_string()),
            )
            .when(team.needs_attention > 0 || unread_done, |row| {
                row.child(status_dot(chrome.accent_attention))
            })
            .child(self.render_team_add(chrome, id, group, cx))
    }

    fn team_view_open(&self, id: &str) -> bool {
        !self.surface.is_terminal() && self.selected_team_id() == Some(id)
    }

    fn render_team_toggle(
        &self,
        chrome: ThemePalette,
        id: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let toggle_id = id.to_owned();
        let toggle = format!("team-toggle-{id}");
        with_hit_target(
            div()
                .id(SharedString::from(toggle.clone()))
                .debug_selector({
                    let toggle = toggle.clone();
                    move || toggle.clone()
                })
                .w(px(16.0))
                .flex_none()
                .flex()
                .justify_center()
                .text_xs()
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
        )
    }

    fn render_team_name(
        &self,
        chrome: ThemePalette,
        team: &Team<'_>,
        id: &str,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let dashboard = Destination::Surface(Surface::Dashboard(id.to_owned()));
        let title: SharedString = format!("{} — open dashboard", team.name).into();
        let name_target = format!("sidebar-team-name-{id}");
        with_hit_target(
            ellipsis(team.name.to_owned())
                .id(SharedString::from(name_target.clone()))
                .debug_selector({
                    let name_target = name_target.clone();
                    move || name_target.clone()
                })
                .flex_1()
                .text_sm()
                .font_weight(FontWeight::BOLD)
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
        )
    }

    fn render_team_add(
        &self,
        chrome: ThemePalette,
        id: &str,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let launch_id = id.to_owned();
        let selector = format!("team-add-{id}");
        with_hit_target(
            div()
                .id(SharedString::from(selector.clone()))
                .flex_none()
                .size(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_sm()
                .text_color(rgb(chrome.text_muted))
                .opacity(0.45)
                .group_hover(group, |s| s.opacity(1.0))
                .hover(move |s| {
                    s.bg(rgb(chrome.bg_active))
                        .text_color(rgb(chrome.text_primary))
                })
                .cursor_pointer()
                .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Add teammate")).into())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.open_launcher(Some(launch_id.clone()));
                    cx.notify();
                }))
                .child("+"),
            selector,
        )
    }

    fn render_team_meta(&self, chrome: ThemePalette, team: &Team<'_>, id: &str) -> Option<Div> {
        let branch = self.render_team_branch(chrome, team, id);
        let folder = self.team_folder_hint(team.cwd);
        if branch.is_none() && folder.is_none() {
            return None;
        }
        let has_branch = branch.is_some();
        Some(
            div()
                .ml(px(20.0))
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap_1p5()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .children(branch)
                .when(has_branch && folder.is_some(), |row| {
                    row.child(div().flex_none().child("·"))
                })
                .when_some(folder, |row, cwd| row.child(ellipsis(cwd).flex_1())),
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
            div()
                .id(SharedString::from(selector.clone()))
                .flex_none()
                .max_w(px(120.0))
                .flex()
                .items_center()
                .gap_1()
                .child(img(super::git_view::GIT_ICON.clone()).size(px(11.0)))
                .child(ellipsis(branch.label()).text_color(rgb(if moved {
                    chrome.accent_amber
                } else {
                    chrome.text_secondary
                })))
                .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into()),
            selector,
        ))
    }

    pub(super) fn render_team_view_switcher(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let views = [
            (
                "Dashboard",
                DASHBOARD_ICON.clone(),
                Surface::Dashboard(id.to_owned()),
            ),
            (
                "Workflow",
                WORKFLOW_ICON.clone(),
                Surface::Workflow(id.to_owned()),
            ),
            (
                "Git",
                super::git_view::GIT_ICON.clone(),
                Surface::Git(id.to_owned()),
            ),
        ];
        div()
            .flex_none()
            .flex()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(chrome.border))
            .children(views.into_iter().map(|(title, icon, surface)| {
                self.render_view_segment(chrome, id, title, icon, surface, cx)
            }))
    }

    fn render_view_segment(
        &self,
        chrome: ThemePalette,
        id: &str,
        title: &'static str,
        icon: Arc<Image>,
        surface: Surface,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = match &surface {
            Surface::Git(team) => self.git_view_open() && self.tool_team() == Some(team.as_str()),
            other => self.surface == *other,
        };
        let destination = Destination::Surface(surface);
        let target = format!("team-{title}-{id}");
        with_hit_target(
            div()
                .id(SharedString::from(target.clone()))
                .debug_selector({
                    let target = target.clone();
                    move || target.clone()
                })
                .flex()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded(px(5.0))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(selected, |seg| seg.bg(rgb(chrome.bg_active)))
                .text_color(rgb(if selected {
                    chrome.text_primary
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

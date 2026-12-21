use std::sync::{Arc, LazyLock};

use gpui::{
    Context, Div, FontWeight, Image, ImageFormat, MouseButton, SharedString, Stateful, div, img,
    prelude::*, px, rgb,
};

use super::team_model::{self, Destination, Team};
use super::team_workspace::{
    APP_ICON, SEARCH_ICON, SETTINGS_ICON, SimpleTooltip, button, ellipsis, launch_agent_shortcut,
};
use super::{ThemePalette, WellsAppView, brand, titlebar_drag_container, with_hit_target};
use crate::attention::UnreadReason;

static HISTORY_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../assets/ui/history.svg").to_vec(),
    ))
});

static SKILL_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../assets/ui/skill.svg").to_vec(),
    ))
});

pub(super) const AGENT_INDENT_PX: f32 = 17.0;
const SUBAGENT_STEP_PX: f32 = 12.0;

fn titlebar_icon(
    chrome: ThemePalette,
    id: &'static str,
    icon: Arc<Image>,
    tip: &'static str,
) -> Stateful<Div> {
    button(chrome, id, img(icon).size(px(16.0)))
        .size(px(28.0))
        .justify_center()
        .debug_selector(move || id.into())
        .tooltip(move |_, cx| cx.new(|_| SimpleTooltip(tip)).into())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn role_chip(chrome: ThemePalette, role: &str, lead: bool) -> Div {
    div()
        .flex_none()
        .px(px(5.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(if lead {
            chrome.accent_gold
        } else {
            chrome.border
        }))
        .text_size(px(10.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if lead {
            chrome.accent_gold
        } else {
            chrome.text_muted
        }))
        .child(role.to_owned())
}

fn footer_item(
    chrome: ThemePalette,
    id: &'static str,
    icon: Arc<Image>,
    label: &'static str,
    keys: Option<String>,
) -> Stateful<Div> {
    button(
        chrome,
        id,
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(img(icon).size(px(15.0)))
            .child(label)
            .when_some(keys, |row, keys| {
                row.child(div().text_color(rgb(chrome.text_muted)).child(keys))
            }),
    )
    .flex_1()
    .min_w(px(0.0))
    .justify_center()
    .py_1p5()
}

fn member_text(chrome: ThemePalette, member: &team_model::Member<'_>, selected: bool) -> Div {
    let role = if member.is_native() {
        format!("{} · Native", member.role)
    } else {
        member.role.to_owned()
    };
    div()
        .min_w(px(0.0))
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(
            ellipsis(member.title.clone())
                .text_sm()
                .text_color(rgb(if selected {
                    chrome.text_primary
                } else {
                    chrome.text_secondary
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w(px(0.0))
                .child(role_chip(chrome, &role, member.is_lead))
                .child(
                    ellipsis(member.state.to_owned())
                        .text_xs()
                        .text_color(rgb(member.color)),
                ),
        )
}

impl WellsAppView {
    fn render_sidebar_titlebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        with_hit_target(
            titlebar_drag_container()
                .id("workspace-titlebar")
                .debug_selector(|| "workspace-titlebar".to_owned())
                .h(px(43.0))
                .flex_none()
                .pl(px(80.0))
                .pr_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(rgb(chrome.border))
                .child(img(APP_ICON.clone()).size(px(20.0)))
                .child(self.render_titlebar_tools(chrome, cx)),
            "workspace-titlebar",
        )
    }

    fn render_titlebar_tools(&self, chrome: ThemePalette, cx: &mut Context<Self>) -> Div {
        let search = titlebar_icon(
            chrome,
            "workspace-search",
            SEARCH_ICON.clone(),
            "Go to · ⌘P",
        )
        .on_click(cx.listener(|view, _, window, cx| {
            view.focus_handle.focus(window, cx);
            view.toggle_palette();
            cx.notify();
        }));
        let settings = titlebar_icon(
            chrome,
            "workspace-settings",
            SETTINGS_ICON.clone(),
            "Settings · ⌘,",
        )
        .on_click(cx.listener(|view, _, window, cx| {
            view.focus_handle.focus(window, cx);
            view.open_settings();
            cx.notify();
        }));
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(search)
            .child(settings)
    }

    fn launch_agent_label(&self, compact: bool, chrome: ThemePalette) -> Div {
        let shortcut = launch_agent_shortcut(&self.keymap, compact);
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_color(rgb(chrome.text_primary))
            .child(if compact { "+" } else { "+ Agent" })
            .when_some(shortcut, |label, keys| {
                label.child(
                    div()
                        .id("workspace-open-folder-shortcut")
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child(keys),
                )
            })
    }

    fn render_sidebar_header(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let space = self.state.layout.active_space().display_name();
        div()
            .flex_none()
            .px_3()
            .pt_3()
            .pb_2()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(chrome.text_primary))
                            .child("Teams"),
                    )
                    .child(ellipsis(space).text_xs().text_color(rgb(chrome.text_muted))),
            )
            .child(self.render_agents_button(cx))
            .child(
                button(
                    chrome,
                    "workspace-open-folder",
                    self.launch_agent_label(compact, chrome),
                )
                .px_2p5()
                .bg(rgb(chrome.bg_elevated))
                .border_1()
                .border_color(rgb(chrome.border))
                .tooltip(|_, cx| {
                    cx.new(|_| SimpleTooltip("Launch an agent in this Space's folder"))
                        .into()
                })
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.open_launcher(None);
                    cx.notify();
                })),
            )
    }

    fn render_sidebar_empty(&self, chrome: ThemePalette, cx: &mut Context<Self>) -> Div {
        div()
            .px_2()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .text_xs()
            .text_color(rgb(chrome.text_secondary))
            .child("No teams in this Space yet.")
            .child(
                button(chrome, "workspace-empty-open-folder", "+ Launch Agent").on_click(
                    cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.open_launcher(None);
                        cx.notify();
                    }),
                ),
            )
    }

    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let history_keys = self
            .keymap
            .badge_for_action(crate::keymap::ShortcutAction::ToggleHistory);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_2()
            .border_t_1()
            .border_color(rgb(chrome.border))
            .child(
                footer_item(
                    chrome,
                    "workspace-skill",
                    SKILL_ICON.clone(),
                    "Wells Skill",
                    None,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.close_overlays();
                    view.skill_open = true;
                    cx.notify();
                })),
            )
            .child(div().w(px(1.0)).h(px(16.0)).bg(rgb(chrome.border)))
            .child(
                footer_item(
                    chrome,
                    "workspace-history",
                    HISTORY_ICON.clone(),
                    "History",
                    history_keys,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.toggle_history_drawer();
                    cx.notify();
                })),
            )
    }

    pub(super) fn render_team_sidebar(
        &self,
        teams: &[Team<'_>],
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let remote_alias = self
            .state
            .layout
            .active_space()
            .scope()
            .alias()
            .map(str::to_owned);
        let width = if compact {
            220.0
        } else {
            self.dock_size(crate::layout_profiles::DockSlot::Left)
        };
        let tree = div()
            .id("workspace-team-tree")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px_2()
            .pb_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(teams.iter().map(|team| self.render_team_group(team, cx)))
            .when_some(remote_alias.clone(), |tree, alias| {
                tree.child(self.render_remote_sessions(&alias, cx))
            })
            .when(teams.is_empty() && remote_alias.is_none(), |tree| {
                tree.child(self.render_sidebar_empty(chrome, cx))
            });
        div()
            .w(px(width))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(chrome.bg_surface))
            .border_r_1()
            .border_color(rgb(chrome.border))
            .child(self.render_sidebar_titlebar(cx))
            .child(self.render_sidebar_header(compact, cx))
            .child(tree)
            .children(self.render_usage_block(cx))
            .child(self.render_sidebar_footer(cx))
    }

    fn unread_done(&self, destination: &Destination) -> bool {
        match destination {
            Destination::Terminal(sid) => {
                self.state.attention.unread_reason(sid) == Some(UnreadReason::BackgroundDone)
            }
            Destination::Surface(_) => false,
        }
    }

    fn render_team_group(&self, team: &Team<'_>, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let branches =
            team_model::branches_matching(&team.members, |member| match &member.destination {
                Destination::Terminal(id) => !self.state.layout.is_sidebar_session_dismissed(id),
                Destination::Surface(_) => true,
            });
        if team.id.is_none() && branches.is_empty() {
            return div();
        }
        let group = div().flex().flex_col().gap(px(2.0));
        let group = match team.id {
            Some(id) => {
                let expanded = !self.folded_teams.contains(id);
                let unread_done = team
                    .members
                    .iter()
                    .any(|m| self.unread_done(&m.destination));
                let header = self.render_team_header(team, id, expanded, unread_done, cx);
                if !expanded {
                    return group.child(header);
                }
                group.child(header)
            }
            None => group.child(
                div()
                    .px_2()
                    .pt_1()
                    .pb(px(2.0))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_muted))
                    .child(team.name.to_uppercase()),
            ),
        };
        let rows = branches
            .into_iter()
            .map(|branch| self.render_sidebar_agent(chrome, team, branch, cx));
        group.child(
            div()
                .ml(px(AGENT_INDENT_PX))
                .pl(px(6.0))
                .border_l_1()
                .border_color(rgb(chrome.border))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(rows),
        )
    }

    fn render_sidebar_agent(
        &self,
        chrome: ThemePalette,
        team: &Team<'_>,
        branch: team_model::Branch,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let member = &team.members[branch.member];
        let (selected, attention) = self.member_flags(member);
        let choice = member.destination.clone();
        let selector = match &choice {
            Destination::Terminal(session_id) => format!("sidebar-session-{session_id}"),
            Destination::Surface(_) => format!("sidebar-member-{choice:?}"),
        };
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .ml(px((branch.depth.min(4) as f32) * SUBAGENT_STEP_PX))
            .pl_1p5()
            .pr_2()
            .py(px(5.0))
            .rounded_md()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap_2()
            .when(selected, |row| row.bg(rgb(chrome.bg_active)))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.select_destination(&choice);
                cx.notify();
            }))
            .child(brand::icon(&member.agent.kind, 18.0))
            .child(member_text(chrome, member, selected))
            .child(self.render_agent_state_dot(chrome, &selector, member.color, attention));
        with_hit_target(row, selector)
    }

    fn member_flags(&self, member: &team_model::Member<'_>) -> (bool, bool) {
        match &member.destination {
            Destination::Terminal(id) => (
                self.surface.is_terminal() && self.state.layout.active_session_id() == Some(id),
                self.state.attention.is_unread(id),
            ),
            Destination::Surface(surface) => (&self.surface == surface, false),
        }
    }

    fn render_agent_state_dot(
        &self,
        chrome: ThemePalette,
        selector: &str,
        color: u32,
        attention: bool,
    ) -> Div {
        if attention {
            let glow = format!("{selector}-glow");
            return with_hit_target(
                super::radar_view::attention_glow(chrome, glow.clone(), color),
                glow,
            );
        }
        div()
            .flex_none()
            .size(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .child(super::team_workspace::status_dot(color))
    }
}

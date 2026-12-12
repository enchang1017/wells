use gpui::{
    Context, Div, FontWeight, KeyDownEvent, MouseButton, ScrollHandle, SharedString, Window,
    WindowControlArea, div, point, prelude::*, px, rgb,
};

use super::team_model::{self, Destination, Surface, Team};
use super::{
    COLOR_ACCENT_AMBER, COLOR_ACCENT_EMERALD, COLOR_ACCENT_SKY, COLOR_BG_BASE,
    COLOR_BG_CARD_ACTIVE, COLOR_BG_CARD_HOVER, COLOR_BG_ELEVATED, COLOR_BG_INPUT, COLOR_BG_SIDEBAR,
    COLOR_BORDER, COLOR_BORDER_SUBTLE, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY,
    WellsAppView, brand, format_wait_duration, now_epoch_ms,
};

const SIDEBAR_WIDTH: f32 = 252.0;
const CARD_WIDTH: f32 = 226.0;
const CARD_HEIGHT: f32 = 108.0;
const GRAPH_COLUMN: f32 = 280.0;
const GRAPH_ROW: f32 = 128.0;
const DASHBOARD_TIMING_WIDTH: f32 = 88.0;

#[derive(Default)]
pub(super) struct Palette {
    pub(super) open: bool,
    query: String,
    selected: usize,
    select_all: bool,
    scroll: ScrollHandle,
}

impl Palette {
    fn reset_selection(&mut self) {
        self.selected = 0;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
    }

    fn insert(&mut self, text: &str) {
        if std::mem::take(&mut self.select_all) {
            self.query.clear();
        }
        self.query.push_str(text);
        self.reset_selection();
    }
}

impl WellsAppView {
    pub(super) fn show_terminal(&mut self) {
        self.surface = Surface::Terminal;
        self.state.clear_text_focus();
    }

    pub(super) fn selected_team_id(&self) -> Option<&str> {
        let session_id = match &self.surface {
            Surface::Dashboard(id) | Surface::Workflow(id) => return Some(id),
            Surface::Activity { owner, .. } => owner,
            Surface::Terminal => self.state.layout.active_session_id()?,
        };
        self.state
            .session_by_id(session_id)?
            .meta
            .team_id
            .as_deref()
    }

    pub(super) fn select_destination(&mut self, target: &Destination) {
        self.palette.open = false;
        self.skill_open = false;
        self.state.history.close();
        self.state.clear_text_focus();
        self.selecting_pane = None;
        self.dragging_split = None;
        match target {
            Destination::Terminal(session_id) => {
                if let Some(session) = self.state.session_by_id(session_id) {
                    if let Some(id) = &session.meta.team_id {
                        self.folded_teams.remove(id);
                    }
                    self.focus_session_in_workspace(session_id.clone());
                }
            }
            Destination::Surface(surface) => {
                if let Surface::Dashboard(id) | Surface::Workflow(id) = surface {
                    self.folded_teams.remove(id);
                }
                self.surface = surface.clone();
            }
        }
    }

    pub(super) fn toggle_palette(&mut self) {
        if self.palette.open {
            self.palette.open = false;
            return;
        }
        self.state.history.close();
        self.state.clear_text_focus();
        self.skill_open = false;
        self.palette = Palette {
            open: true,
            ..Palette::default()
        };
    }

    pub(super) fn handle_palette_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        match (key, keystroke.modifiers.platform) {
            ("escape", _) => self.palette.open = false,
            ("a", true) => self.palette.select_all = true,
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.palette.insert(&text.replace(['\r', '\n'], " "));
                }
            }
            ("enter" | "return", false) => {
                let groups = team_model::teams(&self.state, &self.native_activity);
                let hits = team_model::search(&groups, &self.palette.query);
                if let Some(hit) = hits.get(self.palette.selected.min(hits.len().saturating_sub(1)))
                {
                    self.select_destination(&hit.destination);
                }
            }
            ("up" | "down" | "tab", false) => {
                let groups = team_model::teams(&self.state, &self.native_activity);
                let count = team_model::search(&groups, &self.palette.query).len();
                if count > 0 {
                    let selected = self.palette.selected.min(count - 1);
                    self.palette.selected = if key == "up" || keystroke.modifiers.shift {
                        selected.checked_sub(1).unwrap_or(count - 1)
                    } else {
                        (selected + 1) % count
                    };
                    self.palette.scroll.scroll_to_item(self.palette.selected);
                }
            }
            ("backspace", false) => {
                if std::mem::take(&mut self.palette.select_all) {
                    self.palette.query.clear();
                } else {
                    self.palette.query.pop();
                }
                self.palette.reset_selection();
            }
            _ if !keystroke.modifiers.platform && !keystroke.modifiers.control => {
                let text = keystroke
                    .key_char
                    .as_deref()
                    .or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|text| !text.chars().any(char::is_control)) {
                    self.palette.insert(text);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_team_sidebar(
        &self,
        teams: &[Team<'_>],
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .w(px(if compact { 220.0 } else { SIDEBAR_WIDTH }))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(COLOR_BG_SIDEBAR))
            .border_r_1()
            .border_color(rgb(COLOR_BORDER))
            .child(
                div()
                    .id("workspace-titlebar")
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        }
                    })
                    .h(px(43.0))
                    .flex_none()
                    .pl(px(if compact { 58.0 } else { 80.0 }))
                    .pr_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER))
                    .child(div().text_sm().font_weight(FontWeight::BOLD).child("Wells"))
                    .child(
                        button("workspace-search", if compact { "⌘P" } else { "Go to  ⌘P" })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.toggle_palette();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .h(px(43.0))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child("Teams"),
                    )
                    .child(self.render_agents_button(cx))
                    .child(
                        button(
                            "workspace-open-folder",
                            if compact { "Folder" } else { "Open Folder" },
                        )
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.open_launcher(None);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("workspace-team-tree")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .px_2()
                    .children(teams.iter().map(|team| self.render_team_group(team, cx)))
                    .when(teams.is_empty(), |tree| {
                        tree.child(
                            div()
                                .px_2()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                .child("Open a folder to launch a session.")
                                .child(
                                    button("workspace-empty-open-folder", "Open Folder").on_click(
                                        cx.listener(|view, _, window, cx| {
                                            view.focus_handle.focus(window, cx);
                                            view.open_launcher(None);
                                            cx.notify();
                                        }),
                                    ),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_t_1()
                    .border_color(rgb(COLOR_BORDER))
                    .child(
                        button("workspace-skill", "Wells Skill").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.state.clear_text_focus();
                                view.state.history.close();
                                view.palette.open = false;
                                view.skill_open = true;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button("workspace-history", "History  ⌘Y").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.toggle_history_drawer();
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    fn render_team_group(&self, team: &Team<'_>, cx: &mut Context<Self>) -> Div {
        let team_title = team.name.to_owned();
        let mut group = div()
            .flex()
            .flex_col()
            .gap_1()
            .pb_2()
            .mb_2()
            .border_b_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE));
        if let Some(id) = team.id {
            let expanded = !self.folded_teams.contains(id);
            let toggle_id = id.to_owned();
            let launch_id = id.to_owned();
            let selected = self.selected_team_id() == Some(id);

            group = group.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(format!("team-toggle-{id}"))
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_start()
                            .gap_1()
                            .px_1()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                if !view.folded_teams.remove(&toggle_id) {
                                    view.folded_teams.insert(toggle_id.clone());
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(12.0))
                                    .flex_none()
                                    .text_sm()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child(if expanded { "▾" } else { "▸" }),
                            )
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        ellipsis(team.name.to_owned())
                                            .id(format!("sidebar-team-name-{id}"))
                                            .tooltip({
                                                let title = team_title.clone();
                                                move |_, cx| {
                                                    cx.new(|_| TextTooltip(title.clone().into()))
                                                        .into()
                                                }
                                            })
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(if selected {
                                                COLOR_ACCENT_SKY
                                            } else {
                                                COLOR_TEXT_PRIMARY
                                            })),
                                    )
                                    .when_some(team.cwd, |label, cwd| {
                                        label.child(
                                            ellipsis(cwd.to_owned())
                                                .text_xs()
                                                .text_color(rgb(COLOR_TEXT_MUTED)),
                                        )
                                    }),
                            )
                            .when(team.needs_attention > 0, |row| {
                                row.child(status_dot(COLOR_ACCENT_AMBER))
                            }),
                    )
                    .child(
                        button(format!("team-add-{id}"), "+")
                            .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Add teammate")).into())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.open_launcher(Some(launch_id.clone()));
                                cx.notify();
                            })),
                    ),
            );
            if !expanded {
                return group;
            }
            group = group.child(
                div()
                    .flex()
                    .gap_1()
                    .px_1()
                    .pb_1()
                    .child(self.render_pin(id, "Dashboard", Surface::Dashboard(id.to_owned()), cx))
                    .child(self.render_pin(id, "Workflow", Surface::Workflow(id.to_owned()), cx)),
            );
        } else {
            group = group.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                    .child(team.name.to_owned()),
            );
        }

        group.children(
            team_model::branches(&team.members)
                .into_iter()
                .map(|branch| {
                    let member = &team.members[branch.member];
                    let selected = match &member.destination {
                        Destination::Terminal(id) => {
                            self.surface.is_terminal()
                                && self.state.layout.active_session_id() == Some(id)
                        }
                        Destination::Surface(surface) => &self.surface == surface,
                    };
                    let choice = member.destination.clone();
                    let id = format!("sidebar-member-{choice:?}");
                    div()
                        .id(id)
                        .ml(px((branch.depth.min(5) as f32) * 10.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_l_1()
                        .border_color(rgb(if selected {
                            COLOR_ACCENT_SKY
                        } else if branch.parent.is_some() {
                            COLOR_BORDER
                        } else {
                            COLOR_BG_SIDEBAR
                        }))
                        .when(selected, |row| row.bg(rgb(COLOR_BG_CARD_ACTIVE)))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.select_destination(&choice);
                            cx.notify();
                        }))
                        .child(brand::icon(&member.agent.kind, 18.0))
                        .child(
                            div()
                                .min_w(px(0.0))
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(ellipsis(member.title.clone()).text_sm())
                                .child(
                                    ellipsis(if member.is_native() {
                                        format!("{} · Native", member.role)
                                    } else {
                                        member.role.to_owned()
                                    })
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(status_dot(member.color))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(member.color))
                                        .child(member.state),
                                ),
                        )
                }),
        )
    }

    fn render_pin(
        &self,
        id: &str,
        title: &'static str,
        surface: Surface,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let selected = self.surface == surface;
        let destination = Destination::Surface(surface);
        button(format!("team-{title}-{id}"), title)
            .flex_1()
            .justify_center()
            .border_1()
            .border_color(rgb(COLOR_BORDER))
            .when(selected, |item| {
                item.bg(rgb(COLOR_BG_CARD_ACTIVE))
                    .text_color(rgb(COLOR_ACCENT_SKY))
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.select_destination(&destination);
                cx.notify();
            }))
    }

    pub(super) fn render_palette(
        &self,
        teams: &[Team<'_>],
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let results = team_model::search(teams, &self.palette.query);
        let selected = self.palette.selected.min(results.len().saturating_sub(1));
        let empty = results.is_empty();
        modal("workspace-palette", "Search all", cx, |view| {
            view.palette.open = false
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(COLOR_BG_INPUT))
                .border_1()
                .border_color(rgb(COLOR_ACCENT_SKY))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(COLOR_ACCENT_SKY))
                        .child("All"),
                )
                .child(
                    ellipsis(if self.palette.query.is_empty() {
                        "Search teams, members, and views".to_owned()
                    } else {
                        format!("{}▏", self.palette.query)
                    })
                    .text_sm()
                    .text_color(rgb(if self.palette.query.is_empty() {
                        COLOR_TEXT_MUTED
                    } else {
                        COLOR_TEXT_PRIMARY
                    }))
                    .when(self.palette.select_all, |input| {
                        input.bg(rgb(COLOR_BG_CARD_ACTIVE))
                    }),
                ),
        )
        .child(
            div()
                .id("workspace-palette-results")
                .flex()
                .flex_col()
                .max_h(px(340.0))
                .overflow_y_scroll()
                .track_scroll(&self.palette.scroll)
                .when(empty, |list| {
                    list.child(
                        div()
                            .p_3()
                            .text_sm()
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child("No matching teams, members, or views."),
                    )
                })
                .children(results.into_iter().enumerate().map(|(index, hit)| {
                    let target = hit.destination;
                    div()
                        .id(format!("workspace-palette-result-{index}"))
                        .min_h(px(44.0))
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(selected == index, |item| item.bg(rgb(COLOR_BG_CARD_ACTIVE)))
                        .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.select_destination(&target);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .min_w(px(0.0))
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(
                                    ellipsis(hit.title)
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    ellipsis(hit.detail)
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_SKY))
                                .child(hit.badge),
                        )
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_MUTED))
                .child("↑ ↓ Navigate    ↵ Open    Esc Close"),
        )
    }

    pub(super) fn render_skill_guide(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        modal("workspace-skill-modal", "Wells Skill", cx, |view| view.skill_open = false)
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                    .child("Use Wells Skill to let independent CLI sessions coordinate, delegate, and report progress. Teams and terminal sessions work without the skill."),
            )
            .child(
                self.apply_mono_font(div())
                    .p_3().text_sm().rounded_md().bg(rgb(COLOR_BG_INPUT))
                    .child("wells skill print"),
            )
            .child(
                div().text_sm().text_color(rgb(COLOR_TEXT_SECONDARY))
                    .child("Run wells hooks print claude to review the hooks, then wells hooks install claude to enable provider activity. Open the owning terminal to interact with a provider-managed agent."),
            )
            .child(
                div().flex().gap_2()
                    .child(
                        button("workspace-skill-copy", "Copy Skill command")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string("wells skill print".to_owned()));
                            })),
                    )
                    .child(
                        button("workspace-hooks-copy", "Copy hooks command")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string("wells hooks print claude".to_owned()));
                            })),
                    ),
            )
    }

    pub(super) fn render_team_surface(&self, teams: &[Team<'_>], cx: &mut Context<Self>) -> Div {
        match &self.surface {
            Surface::Dashboard(id) | Surface::Workflow(id) => {
                let team = teams.iter().find(|team| team.id == Some(id));
                let workflow = matches!(&self.surface, Surface::Workflow(_));
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.render_surface_header(
                        if workflow { "Workflow" } else { "Dashboard" },
                        team.map(|team| team.name.to_owned()),
                        cx,
                    ))
                    .when_some(team, |body, team| {
                        body.child(if workflow {
                            self.render_workflow(team, cx)
                        } else {
                            self.render_dashboard(team, cx)
                        })
                    })
                    .when(team.is_none(), |body| {
                        body.child(empty_surface("This team has no sessions."))
                    })
            }
            Surface::Activity { owner, .. } => {
                let destination = Destination::Surface(self.surface.clone());
                let item = teams
                    .iter()
                    .flat_map(|team| &team.members)
                    .find(|member| member.destination == destination);
                let owner_name = self.state.session_by_id(owner).map(|session| {
                    session
                        .name
                        .clone()
                        .unwrap_or_else(|| super::short_session_id(owner))
                });
                let owner_destination = Destination::Terminal(owner.clone());
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.render_surface_header("Native activity", owner_name.clone(), cx))
                    .child(
                        div()
                            .id("workspace-activity-detail")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_5()
                            .text_sm()
                            .when_some(item, |body, member| {
                                body.child(
                                    ellipsis(member.title.clone())
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(detail_row("Role", member.role.to_owned()))
                                .child(detail_row("State", member.state.to_owned()))
                                .child(detail_row(
                                    "Model",
                                    member.model.unwrap_or("Unavailable").to_owned(),
                                ))
                                .child(detail_row(
                                    "Task",
                                    member.task.unwrap_or("Unavailable").to_owned(),
                                ))
                                .child(detail_row("Started", time_since(member.started_ms)))
                                .child(detail_row("Last reported", time_since(member.updated_ms)))
                            })
                            .when(item.is_none(), |body| {
                                body.child(
                                    div()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child("This activity is no longer available."),
                                )
                            })
                            .when_some(owner_name, |body, title| {
                                body.child(
                                    button(
                                        "activity-open-owner",
                                        format!("Open terminal · {title}"),
                                    )
                                    .self_start()
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.focus_handle.focus(window, cx);
                                            view.select_destination(&owner_destination);
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
            }
            Surface::Terminal => div(),
        }
    }

    fn render_surface_header(
        &self,
        title: &'static str,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .h(px(53.0))
            .flex_none()
            .px_5()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when_some(name, |header, name| {
                        header.child(
                            ellipsis(name)
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_SECONDARY)),
                        )
                    }),
            )
            .child(
                button("close-workspace-surface", "Back to Terminal").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.show_terminal();
                        cx.notify();
                    },
                )),
            )
    }

    pub(super) fn render_workspace_status(&self, compact: bool) -> Div {
        let connected = self.state.daemon_connected;
        div()
            .flex_none()
            .h(px(if compact { 24.0 } else { 28.0 }))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_t_1()
            .border_color(rgb(COLOR_BORDER))
            .bg(rgb(COLOR_BG_SIDEBAR))
            .when_some(self.state.status_banner.clone(), |row, text| {
                row.child(
                    ellipsis(text)
                        .flex_1()
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_SECONDARY)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(status_dot(if connected {
                        COLOR_ACCENT_EMERALD
                    } else {
                        COLOR_ACCENT_AMBER
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child(if connected { "Live" } else { "Reconnecting" }),
                    ),
            )
    }

    fn render_dashboard(&self, team: &Team<'_>, cx: &mut Context<Self>) -> Div {
        if team.members.is_empty() {
            return self.render_empty_team_state(team, cx);
        }
        let live_now = self.state.daemon_connected.then(now_epoch_ms);
        let native_count = team
            .members
            .iter()
            .filter(|member| member.is_native())
            .count();
        let live_count = |count: usize| {
            if self.state.daemon_connected {
                count.to_string()
            } else {
                "Unavailable".to_owned()
            }
        };
        let lead = team
            .members
            .iter()
            .find(|member| member.is_lead)
            .map_or_else(|| "Unassigned".to_owned(), |member| member.title.clone());
        div().flex_1().min_h(px(0.0)).min_w(px(0.0)).child(
            div()
                .id("team-dashboard-scroll")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_4()
                .p_5()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(metric(
                            "Live terminals",
                            live_count(team.running),
                            COLOR_ACCENT_SKY,
                        ))
                        .child(metric(
                            "Needs attention",
                            live_count(team.needs_attention),
                            COLOR_ACCENT_AMBER,
                        ))
                        .child(metric("Lead", lead, COLOR_TEXT_PRIMARY))
                        .child(metric(
                            "Native activity",
                            if native_count == 0 {
                                "Unavailable".to_owned()
                            } else {
                                native_count.to_string()
                            },
                            COLOR_ACCENT_EMERALD,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(COLOR_BORDER))
                        .bg(rgb(COLOR_BG_SIDEBAR))
                        .child(
                            div()
                                .flex()
                                .px_3()
                                .py_2()
                                .gap_3()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                .child(div().flex_1().min_w(px(0.0)).child("Member"))
                                .child(div().flex_1().min_w(px(0.0)).child("Task"))
                                .child(div().w(px(86.0)).child("State"))
                                .child(div().w(px(DASHBOARD_TIMING_WIDTH)).child("Elapsed"))
                                .child(div().w(px(DASHBOARD_TIMING_WIDTH)).child("Last report")),
                        )
                        .children(
                            team_model::branches(&team.members)
                                .into_iter()
                                .map(|branch| {
                                    let member = &team.members[branch.member];
                                    let target = member.destination.clone();
                                    let dashboard_name_id =
                                        format!("dashboard-name-{}", branch.member);
                                    let member_title = member.title.clone();
                                    div()
                                        .id(format!("dashboard-member-{target:?}"))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .px_3()
                                        .py_2()
                                        .border_t_1()
                                        .border_color(rgb(COLOR_BORDER_SUBTLE))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.focus_handle.focus(window, cx);
                                            view.select_destination(&target);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(brand::icon(&member.agent.kind, 18.0))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .flex()
                                                        .flex_col()
                                                        .child(
                                                            ellipsis(member.title.clone())
                                                                .id(dashboard_name_id)
                                                                .tooltip(move |_, cx| {
                                                                    cx.new(|_| {
                                                                        TextTooltip(
                                                                            member_title
                                                                                .clone()
                                                                                .into(),
                                                                        )
                                                                    })
                                                                    .into()
                                                                })
                                                                .text_sm(),
                                                        )
                                                        .child(
                                                            ellipsis(if member.is_native() {
                                                                format!("{} · Native", member.role)
                                                            } else {
                                                                member.role.to_owned()
                                                            })
                                                            .text_xs()
                                                            .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .flex()
                                                .flex_col()
                                                .text_xs()
                                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                                .child(ellipsis(
                                                    member
                                                        .task
                                                        .unwrap_or("Task unavailable")
                                                        .to_owned(),
                                                ))
                                                .child(ellipsis(member.model.map_or_else(
                                                    || "Model unavailable".to_owned(),
                                                    |model| format!("Model · {model}"),
                                                ))),
                                        )
                                        .child(
                                            ellipsis(member.state.to_owned())
                                                .w(px(86.0))
                                                .text_xs()
                                                .text_color(rgb(member.color)),
                                        )
                                        .child(
                                            ellipsis(member.elapsed_ms(live_now).map_or_else(
                                                || "Unavailable".to_owned(),
                                                |elapsed| format_wait_duration(0, elapsed),
                                            ))
                                            .w(px(DASHBOARD_TIMING_WIDTH))
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                        )
                                        .child(
                                            ellipsis(time_since(member.updated_ms))
                                                .w(px(DASHBOARD_TIMING_WIDTH))
                                                .text_xs()
                                                .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                        )
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                        .child("Token usage and cost are unavailable."),
                ),
        )
    }

    fn render_workflow(&self, team: &Team<'_>, cx: &mut Context<Self>) -> Div {
        let graph = graph_layout(&team_model::branches(&team.members));
        if graph.is_empty() {
            return self.render_empty_team_state(team, cx);
        }
        let width = graph.iter().map(|node| node.x).fold(0.0, f32::max) + CARD_WIDTH + 48.0;
        let height = graph.iter().map(|node| node.y).fold(0.0, f32::max) + CARD_HEIGHT + 48.0;
        let positions: std::collections::HashMap<_, _> =
            graph.iter().map(|node| (node.member, node)).collect();
        div().flex_1().min_h(px(0.0)).min_w(px(0.0)).child(
            div()
                .id("team-workflow-scroll")
                .size_full()
                .overflow_scroll()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(px(width))
                        .h(px(height))
                        .children(graph.iter().filter_map(|node| {
                            let parent = positions.get(&node.parent?)?;
                            Some(graph_wire(parent, node, team.members[node.member].color))
                        }))
                        .children(graph.iter().map(|node| {
                            let member = &team.members[node.member];
                            let target = member.destination.clone();
                            let workflow_name_id = format!("workflow-name-{target:?}");
                            let member_title = member.title.clone();
                            div()
                                .id(format!("workflow-member-{target:?}"))
                                .absolute()
                                .left(px(node.x))
                                .top(px(node.y))
                                .w(px(CARD_WIDTH))
                                .h(px(CARD_HEIGHT))
                                .flex()
                                .flex_col()
                                .justify_between()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(rgb(if member.is_lead {
                                    COLOR_BG_CARD_ACTIVE
                                } else {
                                    COLOR_BG_ELEVATED
                                }))
                                .border_1()
                                .border_color(rgb(if member.is_lead {
                                    COLOR_ACCENT_SKY
                                } else {
                                    COLOR_BORDER
                                }))
                                .cursor_pointer()
                                .hover(|s| s.border_color(rgb(COLOR_ACCENT_SKY)))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.focus_handle.focus(window, cx);
                                    view.select_destination(&target);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(brand::icon(&member.agent.kind, 22.0))
                                        .child(
                                            ellipsis(member.title.clone())
                                                .flex_1()
                                                .id(workflow_name_id)
                                                .tooltip(move |_, cx| {
                                                    cx.new(|_| {
                                                        TextTooltip(member_title.clone().into())
                                                    })
                                                    .into()
                                                })
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD),
                                        )
                                        .child(status_dot(member.color)),
                                )
                                .child(
                                    ellipsis(member.task.unwrap_or("Task unavailable").to_owned())
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                )
                                .child(
                                    ellipsis(format!("{} · {}", member.role, member.state))
                                        .text_xs()
                                        .text_color(rgb(member.color)),
                                )
                                .child(
                                    ellipsis(format!(
                                        "Last report · {}",
                                        time_since(member.updated_ms)
                                    ))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY)),
                                )
                        })),
                ),
        )
    }

    fn render_empty_team_state(&self, team: &Team<'_>, cx: &mut Context<Self>) -> Div {
        let team_id = team.id.map(str::to_owned);
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w(px(420.0))
                    .p_5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .rounded_lg()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No active sessions in this team"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child("Add a session to start using this workspace."),
                    )
                    .child(
                        button("empty-team-add-session", "Add Session").on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.open_launcher(team_id.clone());
                                cx.notify();
                            },
                        )),
                    ),
            )
    }
}

struct GraphNode {
    member: usize,
    parent: Option<usize>,
    x: f32,
    y: f32,
}

fn graph_layout(branches: &[team_model::Branch]) -> Vec<GraphNode> {
    // Work bottom-up. The last sibling is visited first, and the final
    // reflection restores reading order while keeping parents centered.
    let mut children = vec![Vec::<f32>::new(); branches.len()];
    let mut leaves = 0_u32;
    let mut nodes = Vec::with_capacity(branches.len());
    for branch in branches.iter().rev() {
        let row = match (
            children[branch.member].first(),
            children[branch.member].last(),
        ) {
            (Some(first), Some(last)) => (first + last) / 2.0,
            _ => {
                let row = leaves as f32;
                leaves += 1;
                row
            }
        };
        if let Some(parent) = branch.parent {
            children[parent].push(row);
        }
        nodes.push(GraphNode {
            member: branch.member,
            parent: branch.parent,
            x: 24.0 + branch.depth as f32 * GRAPH_COLUMN,
            y: row,
        });
    }
    for node in &mut nodes {
        node.y = 24.0 + ((leaves - 1) as f32 - node.y) * GRAPH_ROW;
    }
    nodes.reverse();
    nodes
}

fn graph_wire(parent: &GraphNode, node: &GraphNode, color: u32) -> Div {
    let x1 = parent.x + CARD_WIDTH;
    let x2 = node.x;
    let mid = (x1 + x2) / 2.0;
    let y1 = parent.y + CARD_HEIGHT / 2.0;
    let y2 = node.y + CARD_HEIGHT / 2.0;
    let line = rgb(color);
    div()
        .absolute()
        .child(
            div()
                .absolute()
                .left(px(x1))
                .top(px(y1))
                .w(px(mid - x1))
                .h(px(1.0))
                .bg(line),
        )
        .child(
            div()
                .absolute()
                .left(px(mid))
                .top(px(y1.min(y2)))
                .w(px(1.0))
                .h(px((y1 - y2).abs()))
                .bg(line),
        )
        .child(
            div()
                .absolute()
                .left(px(mid))
                .top(px(y2))
                .w(px(x2 - mid))
                .h(px(1.0))
                .bg(line),
        )
}

fn time_since(timestamp: Option<u64>) -> String {
    timestamp.map_or_else(
        || "Unavailable".to_owned(),
        |timestamp| format!("{} ago", format_wait_duration(timestamp, now_epoch_ms())),
    )
}

fn detail_row(label: &'static str, value: String) -> Div {
    div()
        .max_w(px(520.0))
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(rgb(COLOR_TEXT_SECONDARY))
                .child(label),
        )
        .child(ellipsis(value).flex_1())
}

fn empty_surface(text: &'static str) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(COLOR_TEXT_SECONDARY))
        .child(text)
}

fn metric(label: &'static str, value: String, color: u32) -> Div {
    div()
        .w(px(146.0))
        .p_3()
        .flex()
        .flex_col()
        .gap_1()
        .rounded_lg()
        .bg(rgb(COLOR_BG_ELEVATED))
        .border_1()
        .border_color(rgb(COLOR_BORDER))
        .child(
            div()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_SECONDARY))
                .child(label),
        )
        .child(
            ellipsis(value)
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color)),
        )
}

pub(super) fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .flex_none()
        .rounded_md()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(rgb(COLOR_TEXT_SECONDARY))
        .cursor_pointer()
        .hover(|item| {
            item.bg(rgb(COLOR_BG_CARD_HOVER))
                .text_color(rgb(COLOR_TEXT_PRIMARY))
        })
        .child(label.into())
}

fn status_dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(6.0))
        .rounded_full()
        .bg(rgb(color))
}

fn ellipsis(text: String) -> Div {
    div()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

fn modal(
    id: &'static str,
    title: &'static str,
    cx: &mut Context<WellsAppView>,
    close: fn(&mut WellsAppView),
) -> gpui::Stateful<Div> {
    let close_button =
        button(format!("{id}-close"), "Close").on_click(cx.listener(move |view, _, _, cx| {
            close(view);
            cx.notify();
        }));
    // Callers append their content to this panel. The shared overlay builder in
    // ui.rs supplies the click barrier around every workspace modal.
    div()
        .id(id)
        .w(px(540.0))
        .max_w_full()
        .m_4()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_lg()
        .bg(rgb(COLOR_BG_ELEVATED))
        .border_1()
        .border_color(rgb(COLOR_BORDER))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(close_button),
        )
}

struct SimpleTooltip(&'static str);

impl Render for SimpleTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(COLOR_BG_BASE))
            .text_xs()
            .child(self.0)
    }
}

pub(super) struct TextTooltip(pub(super) SharedString);

impl gpui::Render for TextTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        div()
            .max_w(px(360.0))
            .p_2()
            .rounded_md()
            .bg(rgb(COLOR_BG_BASE))
            .text_xs()
            .child(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_places_parent_between_children_with_separate_sibling_rows() {
        let nodes = graph_layout(&[
            team_model::Branch {
                member: 0,
                parent: None,
                depth: 0,
            },
            team_model::Branch {
                member: 1,
                parent: Some(0),
                depth: 1,
            },
            team_model::Branch {
                member: 2,
                parent: Some(0),
                depth: 1,
            },
        ]);
        assert_eq!(nodes[1].x, nodes[2].x);
        assert!(nodes[0].x < nodes[1].x);
        assert!(nodes[1].y < nodes[0].y && nodes[0].y < nodes[2].y);
        assert_eq!(nodes[0].y * 2.0, nodes[1].y + nodes[2].y);
    }
}

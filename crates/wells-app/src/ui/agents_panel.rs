use std::collections::{HashMap, HashSet};

use super::team_model::{self, Destination, Member, Surface, Team};
use super::team_workspace::readable_team_label;
use super::{
    COLOR_ACCENT_AMBER, WellsAppView, format_wait_duration, now_epoch_ms, workspace_overlay,
};
use crate::attention::{
    AgentLocation, AgentStatusFilter, UnreadReason, collect_global_agents, count_matching_agents,
};
use gpui::{
    Context, Div, ElementId, FontWeight, KeyDownEvent, MouseButton, ScrollEvent, SharedString, div,
    prelude::*, px, rgb, rgba,
};
use wells_protocol::AgentState;

#[derive(Default)]
pub(super) struct AgentsPanelState {
    pub(super) open: bool,
    pub(super) filter: AgentStatusFilter,
    selected: usize,
}

struct AgentEntry {
    key: String,
    title: String,
    detail: String,
    state: String,
    color: u32,
    reason: Option<String>,
    wait_since_ms: Option<u64>,
    is_subagent: bool,
    unread: Option<UnreadReason>,
    location_label: Option<String>,
    destination: Destination,
}

struct AgentSection {
    title: String,
    entries: Vec<AgentEntry>,
}

impl WellsAppView {
    pub(super) fn toggle_agents_panel(&mut self) {
        let opening = !self.agents_panel.open;
        if opening {
            self.close_overlays();
            self.agents_panel.open = true;
            self.agents_panel.filter = AgentStatusFilter::All;
            self.agents_panel.selected = 0;
        } else {
            self.agents_panel.open = false;
        }
    }

    pub(super) fn handle_agents_panel_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let toggle = ks.modifiers.platform
            && ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && key.eq_ignore_ascii_case("a");
        if key.eq_ignore_ascii_case("escape") || toggle {
            self.agents_panel.open = false;
        } else if !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt {
            match key.to_ascii_lowercase().as_str() {
                "tab" => {
                    self.agents_panel.filter = if ks.modifiers.shift {
                        self.agents_panel.filter.prev()
                    } else {
                        self.agents_panel.filter.next()
                    };
                    self.agents_panel.selected = 0;
                }
                "up" | "down" => {
                    let teams = team_model::teams(&self.state, &self.native_activity);
                    let queue = self.state.needs_you_queue();
                    let sections =
                        build_sections(&self.state, &teams, &queue, self.agents_panel.filter);
                    let len = sections
                        .iter()
                        .map(|section| section.entries.len())
                        .sum::<usize>();
                    if len > 0 {
                        self.agents_panel.selected = if key == "up" {
                            self.agents_panel.selected.checked_sub(1).unwrap_or(len - 1)
                        } else {
                            (self.agents_panel.selected + 1) % len
                        };
                    }
                }
                "enter" | "return" => {
                    let teams = team_model::teams(&self.state, &self.native_activity);
                    let queue = self.state.needs_you_queue();
                    let sections =
                        build_sections(&self.state, &teams, &queue, self.agents_panel.filter);
                    let destination = sections
                        .iter()
                        .flat_map(|section| &section.entries)
                        .nth(self.agents_panel.selected)
                        .map(|entry| entry.destination.clone());
                    if let Some(destination) = destination {
                        self.activate_agents_panel_destination(&destination);
                        self.agents_panel.open = false;
                    }
                }
                _ => {}
            }
        }
        // Keep all input away from the covered terminal; actions in the panel use its buttons.
        cx.stop_propagation();
        cx.notify();
    }

    fn activate_agents_panel_destination(&mut self, destination: &Destination) {
        match destination {
            Destination::Terminal(session_id) => {
                self.palette.open = false;
                self.skill_open = false;
                self.state.history.close();
                self.jump_to_session(session_id);
            }
            Destination::Surface(_) => {
                self.select_destination(destination);
            }
        }
    }

    pub(super) fn render_agents_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let needs_reply = self
            .state
            .sessions
            .iter()
            .filter(|s| {
                !s.process.is_exited()
                    && matches!(s.status.state, AgentState::Blocked | AgentState::Error)
            })
            .count();
        let unread_done = self.state.attention.unread_done_count();
        let running = self
            .state
            .sessions
            .iter()
            .filter(|s| !s.process.is_exited())
            .count();
        let attention = needs_reply + unread_done;
        let count = if attention > 0 { attention } else { running };
        let tooltip: SharedString = if needs_reply > 0 {
            format!("{needs_reply} agent(s) need your reply · {running} running").into()
        } else if unread_done > 0 {
            format!("{unread_done} finished in the background · {running} running").into()
        } else {
            format!("{running} agent(s) running").into()
        };
        let accent = if needs_reply > 0 {
            chrome.accent_amber
        } else if unread_done > 0 {
            chrome.accent_emerald
        } else {
            chrome.text_secondary
        };
        let badge_bg = if needs_reply > 0 {
            rgba(0xF59E0B2A)
        } else if unread_done > 0 {
            rgba(0x10B9812A)
        } else {
            rgb(chrome.bg_input)
        };
        let badge_text = if needs_reply > 0 {
            chrome.accent_amber
        } else if unread_done > 0 {
            chrome.accent_emerald
        } else {
            chrome.text_muted
        };
        super::with_hit_target(
            div()
                .id("workspace-agents-open")
                .debug_selector(|| "workspace-agents-open".to_owned())
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(accent))
                .cursor_pointer()
                .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                .tooltip(move |_, cx| {
                    cx.new(|_| super::team_workspace::TextTooltip(tooltip.clone()))
                        .into()
                })
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.toggle_agents_panel();
                    cx.notify();
                }))
                .child("Agents")
                .child(
                    div()
                        .px_1()
                        .rounded_full()
                        .bg(badge_bg)
                        .text_xs()
                        .text_color(rgb(badge_text))
                        .child(count.to_string()),
                ),
            "workspace-agents-open",
        )
    }

    pub(super) fn render_agents_panel(
        &self,
        teams: &[Team<'_>],
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let queue = self.state.needs_you_queue();
        let roster = collect_global_agents(&self.state, &self.state.attention);
        let native_subagent_count = teams
            .iter()
            .flat_map(|t| &t.members)
            .filter(|m| m.is_native())
            .count();
        let native_working_count = teams
            .iter()
            .flat_map(|t| &t.members)
            .filter(|m| m.is_native() && m.state == "Running")
            .count();

        let sections = build_sections(&self.state, teams, &queue, self.agents_panel.filter);
        let total_entries = sections
            .iter()
            .map(|section| section.entries.len())
            .sum::<usize>();
        let selected_index = self
            .agents_panel
            .selected
            .min(total_entries.saturating_sub(1));
        let mut offset = 0usize;
        let rendered_sections = sections
            .iter()
            .map(|section| {
                let section_offset = offset;
                offset += section.entries.len();
                self.render_section(section, section_offset, selected_index, cx)
            })
            .collect::<Vec<_>>();
        let total = teams.iter().map(|team| team.members.len()).sum::<usize>();
        let current_filter = self.agents_panel.filter;

        let filter_count = |filter: AgentStatusFilter| -> usize {
            match filter {
                AgentStatusFilter::All => total,
                AgentStatusFilter::NeedsReply => count_matching_agents(&roster, filter),
                AgentStatusFilter::Working => {
                    count_matching_agents(&roster, filter) + native_working_count
                }
                AgentStatusFilter::UnreadDone => count_matching_agents(&roster, filter),
                AgentStatusFilter::SubagentsOnly => {
                    count_matching_agents(&roster, filter) + native_subagent_count
                }
            }
        };

        workspace_overlay("agents-panel-overlay")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
            .child(super::with_hit_target(
                div()
                    .id("agents-panel-dialog")
                    .debug_selector(|| "agents-panel-dialog".to_owned())
                    .w(px(680.0))
                    .max_w_full()
                    .max_h_full()
                    .mx_4()
                    .flex()
                    .flex_col()
                    .min_h(px(0.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .bg(rgb(chrome.bg_elevated))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(chrome.border_subtle))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_lg()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child("Agents"),
                                            )
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_xs()
                                                    .text_color(rgb(chrome.text_secondary))
                                                    .child(format!(
                                                        "{total} agents · {} · ⌘] Next · ⌘[ Prev · ⌘⇧J Attention",
                                                        if self.state.daemon_connected {
                                                            "Live"
                                                        } else {
                                                            "Offline · last known"
                                                        }
                                                    )),
                                            ),
                                    )
                                    .child(super::with_hit_target(
                                        div()
                                            .id("agents-panel-close")
                                            .debug_selector(|| "agents-panel-close".to_owned())
                                            .flex_none()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .text_sm()
                                            .text_color(rgb(chrome.text_secondary))
                                            .cursor_pointer()
                                            .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.agents_panel.open = false;
                                                view.focus_handle.focus(window, cx);
                                                cx.notify();
                                            }))
                                            .child("Close  Esc"),
                                        "agents-panel-close",
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .flex_1()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1()
                                            .children(AgentStatusFilter::ALL.into_iter().map(
                                                |filter| {
                                                    let count = filter_count(filter);
                                                    let label = if filter == AgentStatusFilter::All {
                                                        format!("All ({count})")
                                                    } else {
                                                        format!("{} ({count})", filter.label())
                                                    };
                                                    self.filter_button(
                                                        filter.selector_id(),
                                                        label,
                                                        current_filter == filter,
                                                        filter,
                                                        cx,
                                                    )
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(self.nav_button(
                                                "agents-nav-prev",
                                                "← Prev",
                                                -1,
                                                cx,
                                            ))
                                            .child(self.nav_button(
                                                "agents-nav-next",
                                                "Next →",
                                                1,
                                                cx,
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("agents-panel-list")
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(sections.is_empty(), |list| {
                                list.child(
                                    div()
                                        .p_5()
                                        .text_sm()
                                        .text_color(rgb(chrome.text_secondary))
                                        .child(match current_filter {
                                            AgentStatusFilter::All => {
                                                "No agents are available."
                                            }
                                            AgentStatusFilter::NeedsReply => {
                                                "No agents need your input right now."
                                            }
                                            AgentStatusFilter::Working => {
                                                "No agents are currently working."
                                            }
                                            AgentStatusFilter::UnreadDone => {
                                                "No unread completed background agents."
                                            }
                                            AgentStatusFilter::SubagentsOnly => {
                                                "No subagents are currently active."
                                            }
                                        }),
                                )
                            })
                            .children(rendered_sections),
                    ),
                "agents-panel-dialog",
            ))
    }

    fn filter_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        selected: bool,
        filter: AgentStatusFilter,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        super::with_hit_target(
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_none()
                .px_2()
                .py(px(3.0))
                .rounded_md()
                .border_1()
                .border_color(rgb(if selected {
                    chrome.accent
                } else {
                    chrome.border
                }))
                .bg(if selected {
                    rgb(chrome.bg_active)
                } else {
                    rgb(chrome.bg_input)
                })
                .text_xs()
                .text_color(rgb(if selected {
                    chrome.text_primary
                } else {
                    chrome.text_secondary
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.agents_panel.filter = filter;
                    view.agents_panel.selected = 0;
                    cx.notify();
                }))
                .child(label.into()),
            id,
        )
    }

    fn nav_button(
        &self,
        id: &'static str,
        label: &'static str,
        delta: isize,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        super::with_hit_target(
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_none()
                .px_2()
                .py(px(3.0))
                .rounded_md()
                .border_1()
                .border_color(rgb(chrome.border))
                .bg(rgb(chrome.bg_input))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(chrome.text_primary))
                .cursor_pointer()
                .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    let filter = view.agents_panel.filter;
                    view.cycle_agent_focus_filtered(delta, filter);
                    cx.notify();
                }))
                .child(label),
            id,
        )
    }

    fn render_section(
        &self,
        section: &AgentSection,
        offset: usize,
        selected_index: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border_subtle))
            .bg(rgb(chrome.bg_surface))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_secondary))
                    .child(format!("{} · {}", section.title, section.entries.len())),
            )
            .children(section.entries.iter().enumerate().map(|(index, entry)| {
                let destination = entry.destination.clone();
                let entry_selector = format!("agents-entry-{}", entry.key);
                super::with_hit_target(
                    div()
                        .id(ElementId::Name(SharedString::from(entry_selector.clone())))
                        .debug_selector({
                            let entry_selector = entry_selector.clone();
                            move || entry_selector.clone()
                        })
                        .flex()
                        .items_start()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(rgb(chrome.border_subtle))
                        .when(offset + index == selected_index, |row| {
                            row.bg(rgb(chrome.bg_active))
                        })
                        .cursor_pointer()
                        .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.activate_agents_panel_destination(&destination);
                            view.agents_panel.open = false;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(8.0))
                                .mt(px(5.0))
                                .rounded_full()
                                .bg(rgb(entry.color)),
                        )
                        .child(
                            div()
                                .min_w(px(0.0))
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .min_w(px(0.0))
                                                .flex_1()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(chrome.text_primary))
                                                .child(entry.title.clone()),
                                        )
                                        .when(entry.is_subagent, |row| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded_sm()
                                                    .bg(rgb(chrome.bg_input))
                                                    .border_1()
                                                    .border_color(rgb(chrome.border))
                                                    .text_xs()
                                                    .text_color(rgb(chrome.accent))
                                                    .child("Subagent"),
                                            )
                                        })
                                        .when(
                                            entry.unread == Some(UnreadReason::BackgroundDone),
                                            |row| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded_full()
                                                        .bg(rgba(0x10B9812A))
                                                        .text_xs()
                                                        .text_color(rgb(chrome.accent_emerald))
                                                        .child("Unread"),
                                                )
                                            },
                                        )
                                        .when_some(entry.location_label.clone(), |row, loc| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .text_xs()
                                                    .text_color(rgb(chrome.text_muted))
                                                    .child(loc),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(rgb(entry.color))
                                                .child(entry.state.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(chrome.text_secondary))
                                        .child(entry.detail.clone()),
                                )
                                .when_some(entry.reason.clone(), |body, reason| {
                                    body.child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(chrome.accent_amber))
                                            .child(reason),
                                    )
                                })
                                .when_some(entry.wait_since_ms, |body, since| {
                                    body.child(
                                        div().text_xs().text_color(rgb(chrome.text_muted)).child(
                                            format!(
                                                "Waiting {}",
                                                format_wait_duration(since, now_epoch_ms())
                                            ),
                                        ),
                                    )
                                }),
                        ),
                    entry_selector,
                )
            }))
    }
}

fn build_sections(
    state: &super::AppState,
    teams: &[Team<'_>],
    queue: &[super::NeedsYouItem],
    filter: AgentStatusFilter,
) -> Vec<AgentSection> {
    let roster = collect_global_agents(state, &state.attention);
    let locations: HashMap<&str, &AgentLocation> = roster
        .iter()
        .map(|entry| (entry.session_id.as_str(), &entry.location))
        .collect();

    let pending: HashSet<&str> = queue.iter().map(|item| item.session_id.as_str()).collect();
    let mut sections = Vec::new();

    if matches!(
        filter,
        AgentStatusFilter::All | AgentStatusFilter::NeedsReply
    ) {
        let mut needs_entries: Vec<AgentEntry> = queue
            .iter()
            .map(|item| {
                let session = state.session_by_id(&item.session_id);
                let title = session.map_or_else(
                    || item.display_name.clone(),
                    |session| session_title(state, session),
                );
                let detail = attention_team_title(item, teams);
                let is_subagent = session.is_some_and(|s| s.meta.parent_session_id.is_some());
                let location_label = locations
                    .get(item.session_id.as_str())
                    .map(|loc| loc.display_label());
                AgentEntry {
                    key: item.session_id.clone(),
                    title,
                    detail: format!("{} · {}", item.agent.display_name, detail),
                    state: "Needs You".to_owned(),
                    color: COLOR_ACCENT_AMBER,
                    reason: Some(item.reason.clone()),
                    wait_since_ms: Some(item.since_ms),
                    is_subagent,
                    unread: state.attention.unread_reason(&item.session_id),
                    location_label,
                    destination: Destination::Terminal(item.session_id.clone()),
                }
            })
            .collect();

        // Also include running Error sessions in NeedsReply when not already in Blocked queue.
        if filter == AgentStatusFilter::NeedsReply {
            for entry in roster.iter().filter(|e| {
                e.running
                    && e.state == AgentState::Error
                    && !pending.contains(e.session_id.as_str())
            }) {
                let Some(session) = state.session_by_id(&entry.session_id) else {
                    continue;
                };
                let agent = state.agent_visual_for(session);
                needs_entries.push(AgentEntry {
                    key: entry.session_id.clone(),
                    title: session_title(state, session),
                    detail: format!(
                        "{} · {}",
                        agent.display_name,
                        entry.team_name.as_deref().unwrap_or("Standalone")
                    ),
                    state: "Error".to_owned(),
                    color: super::COLOR_ACCENT_RED,
                    reason: entry.reason.clone(),
                    wait_since_ms: entry.wait_since_ms,
                    is_subagent: entry.is_subagent,
                    unread: entry.unread,
                    location_label: Some(entry.location.display_label()),
                    destination: Destination::Terminal(entry.session_id.clone()),
                });
            }
        }

        if !needs_entries.is_empty() {
            sections.push(AgentSection {
                title: "Needs You".to_owned(),
                entries: needs_entries,
            });
        }
        if filter == AgentStatusFilter::NeedsReply {
            return sections;
        }
    }

    let empty_pending: HashSet<&str> = HashSet::new();
    let mut seen = HashSet::new();
    for team in teams {
        let mut entries = Vec::new();
        for branch in team_model::branches(&team.members) {
            let member = &team.members[branch.member];
            if !member_matches_filter(state, member, filter) {
                continue;
            }
            if let Some(entry) = member_entry(
                state,
                team,
                member,
                branch.depth,
                if filter == AgentStatusFilter::All {
                    &pending
                } else {
                    &empty_pending
                },
                &locations,
                &mut seen,
            ) {
                entries.push(entry);
            }
        }
        if !entries.is_empty() {
            sections.push(AgentSection {
                title: readable_team_label(team, teams),
                entries,
            });
        }
    }
    sections
}

fn member_matches_filter(
    state: &super::AppState,
    member: &Member<'_>,
    filter: AgentStatusFilter,
) -> bool {
    match filter {
        AgentStatusFilter::All => true,
        AgentStatusFilter::NeedsReply => match &member.destination {
            Destination::Terminal(id) => state.session_by_id(id).is_some_and(|s| {
                (!s.process.is_exited()
                    && matches!(s.status.state, AgentState::Blocked | AgentState::Error))
                    || state.attention.unread_reason(id) == Some(UnreadReason::NeedsReply)
            }),
            Destination::Surface(_) => false,
        },
        AgentStatusFilter::Working => match &member.destination {
            Destination::Terminal(id) => state
                .session_by_id(id)
                .is_some_and(|s| !s.process.is_exited() && s.status.state == AgentState::Working),
            Destination::Surface(Surface::Activity { .. }) => member.state == "Running",
            Destination::Surface(_) => false,
        },
        AgentStatusFilter::UnreadDone => match &member.destination {
            Destination::Terminal(id) => {
                state.attention.unread_reason(id) == Some(UnreadReason::BackgroundDone)
            }
            Destination::Surface(_) => false,
        },
        AgentStatusFilter::SubagentsOnly => match &member.destination {
            Destination::Terminal(id) => state
                .session_by_id(id)
                .is_some_and(|s| s.meta.parent_session_id.is_some()),
            Destination::Surface(Surface::Activity { .. }) => true,
            Destination::Surface(_) => false,
        },
    }
}

fn attention_team_title(item: &super::NeedsYouItem, teams: &[Team<'_>]) -> String {
    item.team_id
        .as_deref()
        .and_then(|id| teams.iter().find(|team| team.id == Some(id)))
        .map(|team| readable_team_label(team, teams))
        .or_else(|| item.team_name.clone())
        .unwrap_or_else(|| "Standalone".to_owned())
}

#[allow(clippy::too_many_arguments)]
fn member_entry(
    state: &super::AppState,
    team: &Team<'_>,
    member: &Member<'_>,
    depth: usize,
    pending: &HashSet<&str>,
    locations: &HashMap<&str, &AgentLocation>,
    seen: &mut HashSet<String>,
) -> Option<AgentEntry> {
    let (key, destination, title, state_label, color, is_subagent, unread, location_label) =
        match &member.destination {
            Destination::Terminal(id) => {
                if pending.contains(id.as_str()) || !seen.insert(id.clone()) {
                    return None;
                }
                let session = state.session_by_id(id)?;
                (
                    id.clone(),
                    Destination::Terminal(id.clone()),
                    session_title(state, session),
                    member.state.to_owned(),
                    member.color,
                    session.meta.parent_session_id.is_some(),
                    state.attention.unread_reason(id),
                    locations.get(id.as_str()).map(|loc| loc.display_label()),
                )
            }
            Destination::Surface(Surface::Activity { owner, item }) => {
                let key = format!("native:{owner}:{item:?}");
                if !seen.insert(key.clone()) {
                    return None;
                }
                (
                    key,
                    Destination::Terminal(owner.clone()),
                    member.title.clone(),
                    member.state.to_owned(),
                    member.color,
                    true,
                    None,
                    locations.get(owner.as_str()).map(|loc| loc.display_label()),
                )
            }
            Destination::Surface(_) => return None,
        };
    let role = if let Destination::Surface(Surface::Activity { owner, .. }) = &member.destination {
        let owner_name = state
            .session_by_id(owner)
            .map(|session| session_title(state, session))
            .unwrap_or_else(|| team.name.to_owned());
        format!("{} · Read only · Owner: {owner_name}", member.role)
    } else {
        format!(
            "{}{}",
            member.role,
            if depth > 0 { " · Nested" } else { "" }
        )
    };
    let detail = match member.task.filter(|task| !task.trim().is_empty()) {
        Some(task) => format!("{} · {role} · {task}", member.agent.display_name),
        None => format!("{} · {role}", member.agent.display_name),
    };
    Some(AgentEntry {
        key,
        title,
        detail,
        state: state_label,
        color,
        reason: None,
        wait_since_ms: None,
        is_subagent,
        unread,
        location_label,
        destination,
    })
}

fn session_title(state: &super::AppState, session: &wells_protocol::SessionInfo) -> String {
    if let Some(name) = session
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    {
        return name.to_owned();
    }
    let agent = state.agent_visual_for(session).display_name;
    let folder = std::path::Path::new(&session.cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace");
    let ordinal = state
        .sessions
        .iter()
        .position(|candidate| candidate.id == session.id)
        .map_or(1, |index| index + 1);
    format!("{agent} · {folder} · {ordinal}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use wells_core::activity::{ActivityKind, ActivityState, NativeActivity};
    use wells_protocol::{
        AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
        SessionMeta,
    };

    fn session(id: &str, status: AgentState, since: u64) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: None,
            labels: std::collections::BTreeMap::new(),
            command: vec!["/bin/zsh".to_owned()],
            cwd: "/work/demo".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: since,
            process: ProcessState::Running { pid: 1 },
            status: AgentStatus {
                state: status,
                updated_at_ms: since,
                ..AgentStatus::default()
            },
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn fallback_title_is_human_readable_for_long_and_root_paths() {
        let mut state = super::super::AppState::default();
        let session = wells_protocol::SessionInfo {
            id: wells_protocol::SessionId::new("0123456789abcdef"),
            address: None,
            name: None,
            labels: std::collections::BTreeMap::new(),
            command: vec!["/bin/zsh".to_owned()],
            cwd: "/".to_owned(),
            cols: wells_protocol::DEFAULT_COLS,
            rows: wells_protocol::DEFAULT_ROWS,
            created_at_ms: 1,
            process: wells_protocol::ProcessState::Running { pid: 1 },
            status: wells_protocol::AgentStatus::default(),
            meta: wells_protocol::SessionMeta::default(),
        };
        state.sessions.push(session.clone());
        assert!(!session_title(&state, &session).contains("01234567"));
        assert!(session_title(&state, &session).contains("workspace"));
    }

    #[test]
    fn blocked_queue_is_pinned_once_and_needs_you_filter_uses_queue_order() {
        let state = super::super::AppState {
            sessions: vec![
                session("waiting-old", AgentState::Blocked, 10),
                session("working", AgentState::Working, 30),
                session("waiting-new", AgentState::Blocked, 20),
            ],
            ..super::super::AppState::default()
        };
        let queue = state.needs_you_queue();
        assert_eq!(
            queue
                .iter()
                .map(|item| item.session_id.as_str())
                .collect::<Vec<_>>(),
            ["waiting-old", "waiting-new"]
        );
        let activities = HashMap::new();
        let teams = team_model::teams(&state, &activities);

        let all = build_sections(&state, &teams, &queue, AgentStatusFilter::All);
        assert_eq!(all[0].title, "Needs You");
        assert_eq!(all[0].entries.len(), 2);
        assert_eq!(all[1].title, "Standalone");
        assert_eq!(all[1].entries.len(), 1);
        let terminal_ids = all
            .iter()
            .flat_map(|section| &section.entries)
            .filter_map(|entry| match &entry.destination {
                Destination::Terminal(id) => Some(id.as_str()),
                Destination::Surface(_) => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(terminal_ids, ["waiting-old", "waiting-new", "working"]);

        let needs = build_sections(&state, &teams, &queue, AgentStatusFilter::NeedsReply);
        assert_eq!(needs.len(), 1);
        assert_eq!(
            needs[0]
                .entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>(),
            ["waiting-old", "waiting-new"]
        );
    }

    #[test]
    fn empty_filters_have_no_sections() {
        let state = super::super::AppState::default();
        let activities = HashMap::new();
        let teams = team_model::teams(&state, &activities);
        let queue = state.needs_you_queue();
        for filter in AgentStatusFilter::ALL {
            assert!(build_sections(&state, &teams, &queue, filter).is_empty());
        }
    }

    #[test]
    fn status_filters_include_managed_and_native_subagents() {
        let mut state = super::super::AppState::default();
        let lead = session("lead", AgentState::Working, 10);
        let mut sub_blocked = session("sub-blocked", AgentState::Blocked, 20);
        sub_blocked.meta.parent_session_id = Some(SessionId::new("lead"));
        let mut sub_done = session("sub-done", AgentState::Working, 30);
        sub_done.meta.parent_session_id = Some(SessionId::new("lead"));
        state.apply_sessions(vec![lead, sub_blocked, sub_done.clone()]);

        sub_done.status.state = AgentState::Done;
        sub_done.status.updated_at_ms = 80;
        let _ = state
            .attention
            .on_status_changed(&sub_done, AgentState::Working, Some("lead"));
        state.upsert_session(sub_done);

        let mut activities = HashMap::new();
        activities.insert(
            "lead".to_owned(),
            vec![NativeActivity {
                kind: ActivityKind::Subagent,
                id: "native-working".to_owned(),
                provider_session_id: Some("p-1".to_owned()),
                role: Some("Explore".to_owned()),
                model: None,
                state: ActivityState::Running,
                started_at_ms: Some(40),
                updated_at_ms: 50,
            }],
        );
        let teams = team_model::teams(&state, &activities);
        let queue = state.needs_you_queue();

        let needs_keys: Vec<String> =
            build_sections(&state, &teams, &queue, AgentStatusFilter::NeedsReply)
                .into_iter()
                .flat_map(|s| s.entries)
                .map(|e| e.key)
                .collect();
        assert_eq!(needs_keys, vec!["sub-blocked"]);

        let working_titles: Vec<String> =
            build_sections(&state, &teams, &queue, AgentStatusFilter::Working)
                .into_iter()
                .flat_map(|s| s.entries)
                .map(|e| e.title)
                .collect();
        assert!(working_titles.iter().any(|t| t == "native-working"));
        assert_eq!(working_titles.len(), 2);

        let unread_keys: Vec<String> =
            build_sections(&state, &teams, &queue, AgentStatusFilter::UnreadDone)
                .into_iter()
                .flat_map(|s| s.entries)
                .map(|e| e.key)
                .collect();
        assert_eq!(unread_keys, vec!["sub-done"]);

        let subagent_keys: Vec<String> =
            build_sections(&state, &teams, &queue, AgentStatusFilter::SubagentsOnly)
                .into_iter()
                .flat_map(|s| s.entries)
                .map(|e| e.key)
                .collect();
        assert_eq!(subagent_keys.len(), 3);
        assert!(subagent_keys.contains(&"sub-blocked".to_owned()));
        assert!(subagent_keys.contains(&"sub-done".to_owned()));
    }

    #[test]
    fn native_activity_rows_route_to_the_owner_terminal() {
        let mut state = super::super::AppState::default();
        state
            .sessions
            .push(session("owner", AgentState::Working, 10));
        let mut activities = HashMap::new();
        activities.insert(
            "owner".to_owned(),
            vec![NativeActivity {
                kind: ActivityKind::Subagent,
                id: "native-child".to_owned(),
                provider_session_id: Some("provider-child".to_owned()),
                role: Some("Explore".to_owned()),
                model: None,
                state: ActivityState::Running,
                started_at_ms: Some(20),
                updated_at_ms: 30,
            }],
        );
        let teams = team_model::teams(&state, &activities);
        let sections = build_sections(&state, &teams, &[], AgentStatusFilter::All);
        let native = sections
            .iter()
            .flat_map(|section| &section.entries)
            .find(|entry| entry.title == "native-child")
            .expect("native activity row");
        assert_eq!(
            native.destination,
            Destination::Terminal("owner".to_owned())
        );
        assert!(native.detail.contains("Read only"));
        assert!(native.detail.contains("Owner: Shell · demo · 1"));
    }

    #[test]
    fn same_named_teams_are_disambiguated_by_folder_and_ordinal() {
        let teams = [
            Team {
                id: Some("team-a"),
                name: "Build",
                cwd: Some("/work/one"),
                members: Vec::new(),
                running: 0,
                needs_attention: 0,
            },
            Team {
                id: Some("team-b"),
                name: "Build",
                cwd: Some("/work/two"),
                members: Vec::new(),
                running: 0,
                needs_attention: 0,
            },
        ];
        assert_eq!(readable_team_label(&teams[0], &teams), "Build · one · 1");
        assert_eq!(readable_team_label(&teams[1], &teams), "Build · two · 2");
    }
}

use std::collections::HashSet;

use super::team_model::{self, Destination, Member, Surface, Team};
use super::team_workspace::readable_team_label;
use super::{
    COLOR_ACCENT_AMBER, COLOR_ACCENT_SKY, COLOR_BG_CARD_ACTIVE, COLOR_BG_CARD_HOVER,
    COLOR_BG_ELEVATED, COLOR_BG_INPUT, COLOR_BG_SIDEBAR, COLOR_BORDER, COLOR_BORDER_SUBTLE,
    COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY, WellsAppView, format_wait_duration,
    now_epoch_ms, workspace_overlay,
};
use gpui::{
    Context, Div, ElementId, FontWeight, KeyDownEvent, MouseButton, ScrollEvent, SharedString, div,
    prelude::*, px, rgb, rgba,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AgentsFilter {
    #[default]
    All,
    NeedsYou,
}

#[derive(Default)]
pub(super) struct AgentsPanelState {
    pub(super) open: bool,
    filter: AgentsFilter,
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
            self.agents_panel.filter = AgentsFilter::All;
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
                    self.agents_panel.filter = match self.agents_panel.filter {
                        AgentsFilter::All => AgentsFilter::NeedsYou,
                        AgentsFilter::NeedsYou => AgentsFilter::All,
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
                        self.select_destination(&destination);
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

    pub(super) fn render_agents_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let count = self.state.needs_you_queue().len();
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
                .text_color(rgb(if count > 0 {
                    COLOR_ACCENT_AMBER
                } else {
                    COLOR_TEXT_SECONDARY
                }))
                .cursor_pointer()
                .hover(|row| row.bg(rgb(COLOR_BG_CARD_HOVER)))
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
                        .bg(if count > 0 {
                            rgba(0xF59E0B2A)
                        } else {
                            rgb(COLOR_BG_INPUT)
                        })
                        .text_xs()
                        .text_color(rgb(if count > 0 {
                            COLOR_ACCENT_AMBER
                        } else {
                            COLOR_TEXT_MUTED
                        }))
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
        let queue = self.state.needs_you_queue();
        let sections = build_sections(&self.state, teams, &queue, self.agents_panel.filter);
        let selected_index = self.agents_panel.selected.min(
            sections
                .iter()
                .map(|section| section.entries.len())
                .sum::<usize>(),
        );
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
        let needs_filter = self.agents_panel.filter == AgentsFilter::NeedsYou;
        workspace_overlay("agents-panel-overlay")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
            .child(super::with_hit_target(
                div()
                    .id("agents-panel-dialog")
                    .debug_selector(|| "agents-panel-dialog".to_owned())
                    .w(px(650.0))
                    .max_w_full()
                    .max_h_full()
                    .mx_4()
                    .flex()
                    .flex_col()
                    .min_h(px(0.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .child(
                                div()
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
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                                            .child(format!(
                                            "{total} agents · {} · ⌘⇧A to toggle · ⌘⇧U oldest Needs You",
                                                if self.state.daemon_connected {
                                                    "Live"
                                                } else {
                                                    "Offline · last known"
                                                }
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(self.filter_button(
                                        "agents-filter-all",
                                        "All Agents",
                                        !needs_filter,
                                        AgentsFilter::All,
                                        cx,
                                    ))
                                    .child(self.filter_button(
                                        "agents-filter-needs-you",
                                        format!("Needs You ({})", queue.len()),
                                        needs_filter,
                                        AgentsFilter::NeedsYou,
                                        cx,
                                    )),
                            )
                            .child(super::with_hit_target(
                                div()
                                    .id("agents-panel-close")
                                    .debug_selector(|| "agents-panel-close".to_owned())
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .cursor_pointer()
                                    .hover(|row| row.bg(rgb(COLOR_BG_CARD_HOVER)))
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
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child(if needs_filter {
                                            "No agents need your input right now."
                                        } else {
                                            "No agents are available."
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
        filter: AgentsFilter,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        super::with_hit_target(
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(if selected {
                    COLOR_ACCENT_SKY
                } else {
                    COLOR_BORDER
                }))
                .bg(if selected {
                    rgb(COLOR_BG_CARD_ACTIVE)
                } else {
                    rgb(COLOR_BG_INPUT)
                })
                .text_xs()
                .text_color(rgb(if selected {
                    COLOR_TEXT_PRIMARY
                } else {
                    COLOR_TEXT_SECONDARY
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

    fn render_section(
        &self,
        section: &AgentSection,
        offset: usize,
        selected_index: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .bg(rgb(COLOR_BG_SIDEBAR))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_SECONDARY))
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
                        .border_color(rgb(COLOR_BORDER_SUBTLE))
                        .when(offset + index == selected_index, |row| {
                            row.bg(rgb(COLOR_BG_CARD_ACTIVE))
                        })
                        .cursor_pointer()
                        .hover(|row| row.bg(rgb(COLOR_BG_CARD_HOVER)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.select_destination(&destination);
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
                                                .text_color(rgb(COLOR_TEXT_PRIMARY))
                                                .child(entry.title.clone()),
                                        )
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
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child(entry.detail.clone()),
                                )
                                .when_some(entry.reason.clone(), |body, reason| {
                                    body.child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(COLOR_ACCENT_AMBER))
                                            .child(reason),
                                    )
                                })
                                .when_some(entry.wait_since_ms, |body, since| {
                                    body.child(
                                        div().text_xs().text_color(rgb(COLOR_TEXT_MUTED)).child(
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
    filter: AgentsFilter,
) -> Vec<AgentSection> {
    let pending: HashSet<&str> = queue.iter().map(|item| item.session_id.as_str()).collect();
    let mut sections = Vec::new();
    if !queue.is_empty() {
        sections.push(AgentSection {
            title: "Needs You".to_owned(),
            entries: queue
                .iter()
                .map(|item| {
                    let session = state.session_by_id(&item.session_id);
                    let title = session.map_or_else(
                        || item.display_name.clone(),
                        |session| session_title(state, session),
                    );
                    let detail = attention_team_title(item, teams);
                    AgentEntry {
                        key: item.session_id.clone(),
                        title,
                        detail: format!("{} · {}", item.agent.display_name, detail),
                        state: "Needs You".to_owned(),
                        color: COLOR_ACCENT_AMBER,
                        reason: Some(item.reason.clone()),
                        wait_since_ms: Some(item.since_ms),
                        destination: Destination::Terminal(item.session_id.clone()),
                    }
                })
                .collect(),
        });
    }
    if filter == AgentsFilter::NeedsYou {
        return sections;
    }

    let mut seen = HashSet::new();
    for team in teams {
        let mut entries = Vec::new();
        for branch in team_model::branches(&team.members) {
            let member = &team.members[branch.member];
            if let Some(entry) =
                member_entry(state, team, member, branch.depth, &pending, &mut seen)
            {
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

fn attention_team_title(item: &super::NeedsYouItem, teams: &[Team<'_>]) -> String {
    item.team_id
        .as_deref()
        .and_then(|id| teams.iter().find(|team| team.id == Some(id)))
        .map(|team| readable_team_label(team, teams))
        .or_else(|| item.team_name.clone())
        .unwrap_or_else(|| "Standalone".to_owned())
}

fn member_entry(
    state: &super::AppState,
    team: &Team<'_>,
    member: &Member<'_>,
    depth: usize,
    pending: &HashSet<&str>,
    seen: &mut HashSet<String>,
) -> Option<AgentEntry> {
    let (key, destination, title, state_label, color) = match &member.destination {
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

        let all = build_sections(&state, &teams, &queue, AgentsFilter::All);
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

        let needs = build_sections(&state, &teams, &queue, AgentsFilter::NeedsYou);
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
        assert!(build_sections(&state, &teams, &queue, AgentsFilter::All).is_empty());
        assert!(build_sections(&state, &teams, &queue, AgentsFilter::NeedsYou).is_empty());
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
        let sections = build_sections(&state, &teams, &[], AgentsFilter::All);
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

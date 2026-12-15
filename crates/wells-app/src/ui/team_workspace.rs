use std::collections::HashSet;

use std::sync::{Arc, LazyLock};

use gpui::{
    Context, Div, FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton, ScrollHandle,
    SharedString, Window, div, img, point, prelude::*, px, rgb,
};

use super::team_model::{self, Destination, Surface, Team};
use super::{
    COLOR_ACCENT_AMBER, COLOR_ACCENT_EMERALD, COLOR_ACCENT_SKY, COLOR_BG_BASE,
    COLOR_BG_CARD_ACTIVE, COLOR_BG_CARD_HOVER, COLOR_BG_ELEVATED, COLOR_BG_INPUT, COLOR_BG_SIDEBAR,
    COLOR_BORDER, COLOR_BORDER_SUBTLE, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY,
    WellsAppView, brand, format_wait_duration, now_epoch_ms, titlebar_drag_container,
};
use crate::layout::{NavDirection, SpaceId};

const SIDEBAR_WIDTH: f32 = 252.0;
const CARD_WIDTH: f32 = 226.0;
const CARD_HEIGHT: f32 = 108.0;
const GRAPH_COLUMN: f32 = 280.0;
const GRAPH_ROW: f32 = 128.0;
const DASHBOARD_TIMING_WIDTH: f32 = 88.0;

static APP_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../../assets/AppIcon.png").to_vec(),
    ))
});
static SEARCH_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../assets/ui/search.svg").to_vec(),
    ))
});
static SETTINGS_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../assets/ui/settings.svg").to_vec(),
    ))
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PaletteMode {
    #[default]
    Navigate,
    Actions,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum PaletteAction {
    NewSpace,
    NewSession,
    NewTab,
    NewClaudeTab,
    SplitRight,
    SplitDown,
    ToggleZoomPane,
    EqualizeSplits,
    GrowSplit,
    ShrinkSplit,
    SwapPaneLeft,
    SwapPaneRight,
    SwapPaneUp,
    SwapPaneDown,
    RenameTab,
    TogglePinTab,
    MoveTabLeft,
    MoveTabRight,
    ParkTab,
    RestoreParkedTab,
    MoveTabToSpace(SpaceId),
    ClosePane,
    CloseTab,
    KillPane,
    ToggleInspector,
    ToggleHistory,
    ToggleAgents,
    JumpToNeedsYou,
    ToggleSidebar,
    NextTab,
    PreviousTab,
    NextAgent,
    PreviousAgent,
    FindInTerminal,
    ClearTerminal,
    ZoomIn,
    ZoomOut,
    ResetFontSize,
    Refresh,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum PaletteTarget {
    Space(SpaceId),
    Destination(Destination),
    WorkspaceTab(u64),
    ParkedTab(usize),
    History,
    Action(PaletteAction),
}

struct PaletteResult {
    title: String,
    detail: String,
    badge: &'static str,
    target: PaletteTarget,
}

#[derive(Default)]
pub(super) struct Palette {
    pub(super) open: bool,
    query: String,
    selected: usize,
    select_all: bool,
    mode: PaletteMode,
    scroll: ScrollHandle,
}

impl Palette {
    fn reset_selection(&mut self) {
        self.selected = 0;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
    }

    pub(super) fn insert(&mut self, text: &str) {
        if std::mem::take(&mut self.select_all) {
            self.query.clear();
        }
        if self.mode == PaletteMode::Navigate && self.query.is_empty() && text.starts_with('>') {
            self.mode = PaletteMode::Actions;
            self.query
                .push_str(text.trim_start_matches('>').trim_start());
        } else {
            self.query.push_str(text);
        }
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
                let team_id = self
                    .state
                    .session_by_id(session_id)
                    .map(|session| session.meta.team_id.clone());
                if let Some(team_id) = team_id {
                    self.record_recent_destination(target.clone());
                    if let Some(id) = team_id {
                        self.folded_teams.remove(&id);
                    }
                    self.focus_session_in_workspace(session_id.clone());
                }
            }
            Destination::Surface(surface) => {
                self.record_recent_destination(target.clone());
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
        self.close_overlays();
        self.palette = Palette {
            open: true,
            ..Palette::default()
        };
    }

    pub(super) fn toggle_action_palette(&mut self) {
        if self.palette.open {
            self.palette.mode = PaletteMode::Actions;
            self.palette.query.clear();
            self.palette.reset_selection();
            return;
        }
        self.toggle_palette();
        self.palette.mode = PaletteMode::Actions;
    }

    pub(super) fn open_parked_tabs_palette(&mut self) {
        self.close_overlays();
        self.palette = Palette {
            open: true,
            query: "parked".to_owned(),
            mode: PaletteMode::Navigate,
            ..Palette::default()
        };
    }

    pub(super) fn record_recent_destination(&mut self, destination: Destination) {
        self.recent_destinations.retain(|item| item != &destination);
        self.recent_destinations.insert(0, destination);
        self.recent_destinations.truncate(20);
    }

    pub(super) fn jump_to_needs_you(&mut self) {
        if let Some(item) = self.state.needs_you_queue().first() {
            self.state.banner_selected_index = 0;
            self.focus_session_in_workspace(item.session_id.clone());
        } else {
            self.state.status_banner = Some("No agents need your input".to_owned());
        }
    }

    pub(super) fn handle_palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        if key.eq_ignore_ascii_case("p")
            && keystroke.modifiers.platform
            && keystroke.modifiers.shift
        {
            self.palette.mode = PaletteMode::Actions;
            self.palette.query.clear();
            self.palette.reset_selection();
            cx.stop_propagation();
            cx.notify();
            return;
        }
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
                let results = self.palette_results(&groups);
                if let Some(result) =
                    results.get(self.palette.selected.min(results.len().saturating_sub(1)))
                {
                    self.execute_palette_target(&result.target, window);
                }
            }
            ("up" | "down" | "tab", false) => {
                let groups = team_model::teams(&self.state, &self.native_activity);
                let count = self.palette_results(&groups).len();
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
                if self.palette.mode == PaletteMode::Actions && self.palette.query.is_empty() {
                    self.palette.mode = PaletteMode::Navigate;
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

    fn execute_palette_target(&mut self, target: &PaletteTarget, window: &mut Window) {
        match target {
            PaletteTarget::Space(space_id) => {
                self.palette.open = false;
                self.select_workspace_space_by_id(space_id);
            }
            PaletteTarget::Destination(destination) => self.select_destination(destination),
            PaletteTarget::WorkspaceTab(id) => {
                if let Some((space_idx, tab_idx)) = self.state.layout.find_tab_by_id(*id) {
                    if space_idx != self.state.layout.active_space {
                        self.state.layout.select_space(space_idx);
                    }
                    self.select_workspace_tab(tab_idx);
                    self.palette.open = false;
                }
            }
            PaletteTarget::ParkedTab(index) => {
                self.palette.open = false;
                self.restore_parked_tab_at(*index);
            }
            PaletteTarget::History => {
                self.palette.open = false;
                self.toggle_history_drawer();
            }
            PaletteTarget::Action(action) => {
                self.palette.open = false;
                match action {
                    PaletteAction::NewSpace => self.open_create_space_modal(),
                    PaletteAction::NewSession => self.open_launcher(None),
                    PaletteAction::NewTab => self.open_new_tab(),
                    PaletteAction::NewClaudeTab => {
                        self.open_new_tab_command(vec!["claude".to_owned()])
                    }
                    PaletteAction::SplitRight => {
                        self.show_terminal();
                        self.split_focused_pane(crate::layout::SplitAxis::Horizontal);
                    }
                    PaletteAction::SplitDown => {
                        self.show_terminal();
                        self.split_focused_pane(crate::layout::SplitAxis::Vertical);
                    }
                    PaletteAction::ToggleZoomPane => self.toggle_zoom_focused_pane(),
                    PaletteAction::EqualizeSplits => self.equalize_active_splits(),
                    PaletteAction::GrowSplit => self.adjust_focused_split_ratio(true),
                    PaletteAction::ShrinkSplit => self.adjust_focused_split_ratio(false),
                    PaletteAction::SwapPaneLeft => self.swap_focused_pane(NavDirection::Left),
                    PaletteAction::SwapPaneRight => self.swap_focused_pane(NavDirection::Right),
                    PaletteAction::SwapPaneUp => self.swap_focused_pane(NavDirection::Up),
                    PaletteAction::SwapPaneDown => self.swap_focused_pane(NavDirection::Down),
                    PaletteAction::RenameTab => self.open_rename_active_tab_modal(),
                    PaletteAction::TogglePinTab => self.toggle_pin_active_tab(),
                    PaletteAction::MoveTabLeft => self.move_active_tab(-1),
                    PaletteAction::MoveTabRight => self.move_active_tab(1),
                    PaletteAction::ParkTab => self.park_active_tab(),
                    PaletteAction::RestoreParkedTab => self.restore_latest_parked_tab(),
                    PaletteAction::MoveTabToSpace(space_id) => {
                        self.move_active_tab_to_space(space_id)
                    }
                    PaletteAction::ClosePane => self.close_focused_pane(window),
                    PaletteAction::CloseTab => {
                        self.close_tab_by_index(self.state.layout.active_tab_index(), window)
                    }
                    PaletteAction::KillPane => self.kill_focused_pane(window),
                    PaletteAction::ToggleInspector => self.toggle_inspector(),
                    PaletteAction::ToggleHistory => self.toggle_history_drawer(),
                    PaletteAction::ToggleAgents => self.toggle_agents_panel(),
                    PaletteAction::JumpToNeedsYou => {
                        self.jump_to_needs_you();
                    }
                    PaletteAction::ToggleSidebar => {
                        self.state.layout.sidebar_visible = !self.state.layout.sidebar_visible;
                        self.save_layout();
                    }
                    PaletteAction::NextTab => self.cycle_workspace_tab(1),
                    PaletteAction::PreviousTab => self.cycle_workspace_tab(-1),
                    PaletteAction::NextAgent => self.cycle_agent_focus(1),
                    PaletteAction::PreviousAgent => self.cycle_agent_focus(-1),
                    PaletteAction::FindInTerminal => self.open_terminal_search(),
                    PaletteAction::ClearTerminal => self.clear_focused_terminal(),
                    PaletteAction::ZoomIn => self
                        .zoom_terminal_font_by(crate::terminal::TERMINAL_FONT_ZOOM_STEP_PX, window),
                    PaletteAction::ZoomOut => self.zoom_terminal_font_by(
                        -crate::terminal::TERMINAL_FONT_ZOOM_STEP_PX,
                        window,
                    ),
                    PaletteAction::ResetFontSize => self.reset_terminal_font_size(window),
                    PaletteAction::Refresh => {
                        self.backend.send(crate::backend::BackendCommand::Refresh);
                        self.backend
                            .send(crate::backend::BackendCommand::RefreshHistory);
                        self.request_inspector_refresh(true);
                        self.state.status_banner =
                            Some("Refreshing sessions & history...".to_owned());
                    }
                }
            }
        }
    }

    fn palette_action_results(&self, query: &str) -> Vec<PaletteResult> {
        let zoomed = self.state.layout.is_active_tab_zoomed();
        let pinned = self.state.layout.active_tab().pinned;
        let parked_count = self.state.layout.parked_tabs.len();
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();

        let mut results = palette_actions_with_context(query, zoomed, pinned, parked_count);

        if self.state.layout.spaces.len() > 1 {
            let active_space_id = self.state.layout.active_space_id();
            for space in &self.state.layout.spaces {
                if &space.id == active_space_id {
                    continue;
                }
                let title = format!("Move Tab to Space · {}", space.name);
                let detail = format!(
                    "Move active tab into space {} (keep sessions alive)",
                    space.name
                );
                if query_matches(&terms, &title, &detail) {
                    results.push(PaletteResult {
                        title,
                        detail,
                        badge: "Action",
                        target: PaletteTarget::Action(PaletteAction::MoveTabToSpace(
                            space.id.clone(),
                        )),
                    });
                }
            }
        }
        results
    }

    fn palette_results(&self, teams: &[Team<'_>]) -> Vec<PaletteResult> {
        if self.palette.mode == PaletteMode::Actions {
            return self.palette_action_results(&self.palette.query);
        }
        let query = self.palette.query.trim();
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut results = Vec::new();
        let mut seen = HashSet::new();
        let queue = self.state.needs_you_queue();
        for item in &queue {
            if let Some(mut result) =
                self.destination_result(teams, &Destination::Terminal(item.session_id.clone()))
            {
                result.badge = "Needs You";
                result.detail = format!("{} · {}", result.detail, item.reason);
                if query_matches(&terms, &result.title, &result.detail) {
                    insert_unique_result(&mut results, &mut seen, result);
                }
            }
        }

        if query.is_empty() {
            for destination in &self.recent_destinations {
                if matches!(
                    destination,
                    Destination::Surface(Surface::Dashboard(_) | Surface::Workflow(_))
                ) {
                    continue;
                }
                if let Some(result) = self.destination_result(teams, destination) {
                    insert_unique_result(&mut results, &mut seen, result);
                }
            }
            if results.is_empty() {
                for team in teams {
                    for member in &team.members {
                        if let Destination::Terminal(id) = &member.destination
                            && self
                                .state
                                .session_by_id(id)
                                .is_some_and(|session| !session.process.is_exited())
                            && let Some(result) =
                                self.destination_result(teams, &member.destination)
                        {
                            insert_unique_result(&mut results, &mut seen, result);
                        }
                    }
                }
            }
            return results;
        }

        let lower_query = query.to_lowercase();
        let dashboard_explicit = lower_query.contains("dashboard");
        let workflow_explicit = lower_query.contains("workflow");
        for hit in team_model::search(teams, query) {
            if !view_is_explicit(&hit.destination, dashboard_explicit, workflow_explicit) {
                continue;
            }
            let result =
                self.destination_result(teams, &hit.destination)
                    .unwrap_or(PaletteResult {
                        title: hit.title,
                        detail: hit.detail,
                        badge: hit.badge,
                        target: PaletteTarget::Destination(hit.destination),
                    });
            insert_unique_result(&mut results, &mut seen, result);
        }

        for summary in self.state.space_summaries() {
            let machine_label = summary.machine.as_deref().unwrap_or("local");
            let cwd_part = summary
                .default_cwd
                .as_deref()
                .map(|cwd| format!(" · {cwd}"))
                .unwrap_or_default();
            let detail = format!(
                "Space · {machine_label}{cwd_part} · {} tab{}",
                summary.tab_count,
                if summary.tab_count == 1 { "" } else { "s" }
            );
            if query_matches(&terms, &summary.name, &detail) {
                insert_unique_result(
                    &mut results,
                    &mut seen,
                    PaletteResult {
                        title: summary.name,
                        detail,
                        badge: if summary.active {
                            "Active Space"
                        } else {
                            "Space"
                        },
                        target: PaletteTarget::Space(summary.id),
                    },
                );
            }
        }

        let multi_space = self.state.layout.spaces.len() > 1;
        for space in &self.state.layout.spaces {
            for (index, tab) in space.tabs.iter().enumerate() {
                let label = tab
                    .title
                    .clone()
                    .or_else(|| {
                        tab.active_session_id()
                            .and_then(|id| self.state.session_by_id(id))
                            .and_then(|session| session.name.clone())
                    })
                    .unwrap_or_else(|| format!("Tab {}", index + 1));
                let mut detail = tab
                    .active_session_id()
                    .and_then(|id| self.state.session_by_id(id))
                    .map(|session| {
                        let agent = self.state.agent_visual_for(session).display_name;
                        format!("{} · {}", agent, session.cwd)
                    })
                    .unwrap_or_else(|| "Empty workspace tab".to_owned());
                if multi_space {
                    detail = format!("{} · {detail}", space.name);
                }
                if query_matches(&terms, &label, &detail) {
                    let target = tab
                        .active_session_id()
                        .map(|session_id| {
                            PaletteTarget::Destination(Destination::Terminal(session_id.to_owned()))
                        })
                        .unwrap_or(PaletteTarget::WorkspaceTab(tab.id));
                    insert_unique_result(
                        &mut results,
                        &mut seen,
                        PaletteResult {
                            title: label,
                            detail,
                            badge: "Tab",
                            target,
                        },
                    );
                }
            }
        }
        for (index, parked) in self.state.layout.parked_tabs.iter().enumerate() {
            let label = parked
                .tab
                .title
                .clone()
                .or_else(|| {
                    parked
                        .tab
                        .active_session_id()
                        .and_then(|id| self.state.session_by_id(id))
                        .and_then(|session| session.name.clone())
                })
                .unwrap_or_else(|| format!("Parked Tab {}", index + 1));
            let space_name = self
                .state
                .layout
                .spaces
                .iter()
                .find(|s| s.id == parked.source_space_id)
                .map(|s| s.name.as_str())
                .unwrap_or(parked.source_space_id.as_str());
            let detail = format!(
                "Parked tab · from {space_name} · {} pane{} · Restore",
                parked.tab.pane_count(),
                if parked.tab.pane_count() == 1 {
                    ""
                } else {
                    "s"
                }
            );
            if query_matches(&terms, &label, &detail) {
                insert_unique_result(
                    &mut results,
                    &mut seen,
                    PaletteResult {
                        title: label,
                        detail,
                        badge: "Parked",
                        target: PaletteTarget::ParkedTab(index),
                    },
                );
            }
        }
        if lower_query.contains("history") {
            let target = PaletteTarget::History;
            insert_unique_result(
                &mut results,
                &mut seen,
                PaletteResult {
                    title: "History".to_owned(),
                    detail: "Search sessions and revive teams".to_owned(),
                    badge: "View",
                    target,
                },
            );
        }
        results
    }

    fn destination_result(
        &self,
        teams: &[Team<'_>],
        destination: &Destination,
    ) -> Option<PaletteResult> {
        match destination {
            Destination::Terminal(id) => {
                let session = self.state.session_by_id(id)?;
                if session.process.is_exited() {
                    return None;
                }
                let member = teams
                    .iter()
                    .flat_map(|team| &team.members)
                    .find(|member| member.destination == *destination);
                let agent = self.state.agent_visual_for(session);
                let title = session
                    .name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| {
                        let folder = std::path::Path::new(&session.cwd)
                            .file_name()
                            .and_then(|name| name.to_str())
                            .filter(|name| !name.is_empty())
                            .unwrap_or("workspace");
                        let ordinal = self
                            .state
                            .sessions
                            .iter()
                            .position(|candidate| candidate.id == session.id)
                            .map_or(1, |index| index + 1);
                        format!("{} · {folder} · {ordinal}", agent.display_name)
                    });
                let group = session
                    .meta
                    .team_id
                    .as_deref()
                    .and_then(|id| teams.iter().find(|team| team.id == Some(id)))
                    .map(|team| readable_team_label(team, teams))
                    .unwrap_or_else(|| "Standalone".to_owned());
                let role = member.map_or("Agent", |member| member.role);
                Some(PaletteResult {
                    title,
                    detail: format!("{group} · {role} · {}", session.cwd),
                    badge: member.map_or("Terminal", |member| member.state),
                    target: PaletteTarget::Destination(destination.clone()),
                })
            }
            Destination::Surface(Surface::Activity { owner, .. }) => {
                let member = teams
                    .iter()
                    .flat_map(|team| &team.members)
                    .find(|member| member.destination == *destination)?;
                let owner = self.state.session_by_id(owner)?;
                Some(PaletteResult {
                    title: member.title.clone(),
                    detail: format!(
                        "{} · {} · {}",
                        owner.name.as_deref().unwrap_or("Owner"),
                        member.role,
                        owner.cwd
                    ),
                    badge: "Activity",
                    target: PaletteTarget::Destination(destination.clone()),
                })
            }
            Destination::Surface(Surface::Dashboard(id)) => {
                let team = teams.iter().find(|team| team.id == Some(id.as_str()))?;
                Some(PaletteResult {
                    title: format!("Dashboard · {}", readable_team_label(team, teams)),
                    detail: team.cwd.unwrap_or_default().to_owned(),
                    badge: "View",
                    target: PaletteTarget::Destination(destination.clone()),
                })
            }
            Destination::Surface(Surface::Workflow(id)) => {
                let team = teams.iter().find(|team| team.id == Some(id.as_str()))?;
                Some(PaletteResult {
                    title: format!("Workflow · {}", readable_team_label(team, teams)),
                    detail: team.cwd.unwrap_or_default().to_owned(),
                    badge: "View",
                    target: PaletteTarget::Destination(destination.clone()),
                })
            }
            Destination::Surface(Surface::Terminal) => None,
        }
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
            .child(super::with_hit_target(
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
                    .border_color(rgb(COLOR_BORDER))
                    .child(img(APP_ICON.clone()).size(px(20.0)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                button("workspace-search", img(SEARCH_ICON.clone()).size(px(16.0)))
                                    .size(px(28.0))
                                    .justify_center()
                                    .debug_selector(|| "workspace-search".into())
                                    .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Go to · ⌘P")).into())
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.focus_handle.focus(window, cx);
                                        view.toggle_palette();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button(
                                    "workspace-settings",
                                    img(SETTINGS_ICON.clone()).size(px(16.0)),
                                )
                                .size(px(28.0))
                                .justify_center()
                                .debug_selector(|| "workspace-settings".into())
                                .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Settings · ⌘,")).into())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.focus_handle.focus(window, cx);
                                        view.open_settings();
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
                "workspace-titlebar",
            ))
            .child(self.render_spaces_section(compact, cx))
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
                                view.close_overlays();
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
        let sidebar_branches =
            team_model::branches_matching(&team.members, |member| match &member.destination {
                Destination::Terminal(id) => !self.state.layout.is_sidebar_session_dismissed(id),
                Destination::Surface(_) => true,
            });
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
                            .debug_selector({
                                let team_toggle = format!("team-toggle-{id}");
                                move || team_toggle.clone()
                            })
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

        group.children(sidebar_branches.into_iter().map(|branch| {
            let member = &team.members[branch.member];
            let selected = match &member.destination {
                Destination::Terminal(id) => {
                    self.surface.is_terminal() && self.state.layout.active_session_id() == Some(id)
                }
                Destination::Surface(surface) => &self.surface == surface,
            };
            let choice = member.destination.clone();
            let id = format!("sidebar-member-{choice:?}");
            let selector = match &choice {
                Destination::Terminal(session_id) => format!("sidebar-session-{session_id}"),
                Destination::Surface(_) => id.clone(),
            };
            super::with_hit_target(
                div()
                    .id(id)
                    .debug_selector({
                        let selector = selector.clone();
                        move || selector.clone()
                    })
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
                    ),
                selector,
            )
        }))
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
        let results = self.palette_results(teams);
        let selected = self.palette.selected.min(results.len().saturating_sub(1));
        let empty = results.is_empty();
        modal(
            "workspace-palette",
            if self.palette.mode == PaletteMode::Actions {
                "Actions"
            } else {
                "Go to"
            },
            cx,
            |view| view.palette.open = false,
        )
        .child(super::with_hit_target(
            div()
                .debug_selector(|| "workspace-palette-input".to_owned())
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(COLOR_BG_INPUT))
                .border_1()
                .border_color(rgb(COLOR_ACCENT_SKY))
                .child(div().text_sm().text_color(rgb(COLOR_ACCENT_SKY)).child(
                    if self.palette.mode == PaletteMode::Actions {
                        "Actions"
                    } else {
                        "Go to"
                    },
                ))
                .child(
                    ellipsis(if self.palette.query.is_empty() {
                        if self.palette.mode == PaletteMode::Actions {
                            "Search actions by name or shortcut".to_owned()
                        } else {
                            "Search Space, Team, folder, tab, or Agent · > Actions".to_owned()
                        }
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
            "workspace-palette-input",
        ))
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
                            .child(if self.palette.mode == PaletteMode::Actions {
                                "No actions match this search. Try a verb or shortcut."
                            } else {
                                "No work matches this search. Try a Team, folder, tab, or Agent name."
                            }),
                    )
                })
                .children(results.into_iter().enumerate().map(|(index, hit)| {
                    let target = hit.target;
                    super::with_hit_target(
                        div()
                            .id(format!("workspace-palette-result-{index}"))
                            .debug_selector(move || format!("workspace-palette-result-{index}"))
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
                                view.execute_palette_target(&target, window);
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
                            ),
                        format!("workspace-palette-result-{index}"),
                    )
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_MUTED))
                .child("↑ ↓ Navigate    ↵ Open    Esc Close    > / ⌘⇧P / ⌘/ Actions    ⌘Y History"),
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

fn query_matches(terms: &[String], title: &str, detail: &str) -> bool {
    if terms.is_empty() {
        return true;
    }
    let haystack = format!("{title} {detail}").to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

fn insert_unique_result(
    results: &mut Vec<PaletteResult>,
    seen: &mut HashSet<PaletteTarget>,
    result: PaletteResult,
) {
    if seen.insert(result.target.clone()) {
        results.push(result);
    }
}

fn view_is_explicit(destination: &Destination, dashboard: bool, workflow: bool) -> bool {
    match destination {
        Destination::Surface(Surface::Dashboard(_)) => dashboard,
        Destination::Surface(Surface::Workflow(_)) => workflow,
        _ => true,
    }
}

pub(super) fn readable_team_label(team: &Team<'_>, teams: &[Team<'_>]) -> String {
    let base = if team.id == Some(team.name) {
        "Team"
    } else {
        team.name
    };
    let matching: Vec<_> = teams
        .iter()
        .filter(|candidate| {
            if candidate.id == Some(candidate.name) {
                "Team" == base
            } else {
                candidate.name == base
            }
        })
        .collect();
    if matching.len() < 2 {
        return base.to_owned();
    }
    let folder = team
        .cwd
        .and_then(|cwd| std::path::Path::new(cwd).file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace");
    let ordinal = matching
        .iter()
        .position(|candidate| candidate.id == team.id)
        .map_or(1, |index| index + 1);
    format!("{base} · {folder} · {ordinal}")
}

#[cfg(test)]
fn palette_actions(query: &str) -> Vec<PaletteResult> {
    palette_actions_with_context(query, false, false, 0)
}

fn palette_actions_with_context(
    query: &str,
    zoomed: bool,
    pinned: bool,
    parked_count: usize,
) -> Vec<PaletteResult> {
    let zoom_title = if zoomed { "Unzoom Pane" } else { "Zoom Pane" };
    let zoom_detail = if zoomed {
        "Restore split pane layout from zoomed view"
    } else {
        "Temporarily zoom focused split pane to full viewport"
    };
    let pin_detail = if pinned {
        "Unpin active tab so it can be moved or closed"
    } else {
        "Pin active tab to front and protect from accidental close"
    };
    let restore_parked_detail = if parked_count > 0 {
        "Restore most recently parked tab into active space"
    } else {
        "Restore a parked tab into active space"
    };
    let actions = [
        (
            PaletteAction::NewSpace,
            "New Space",
            "Create a project space",
            "Space",
        ),
        (
            PaletteAction::NewSession,
            "New Session",
            "Launch a terminal session",
            "⌘N",
        ),
        (
            PaletteAction::NewTab,
            "New Tab",
            "Open an empty terminal tab",
            "⌘T",
        ),
        (
            PaletteAction::NewClaudeTab,
            "New Claude Tab",
            "Open a terminal tab running Claude Code",
            "⌘L",
        ),
        (
            PaletteAction::SplitRight,
            "Split Right",
            "Open a terminal beside the current pane",
            "⌘D",
        ),
        (
            PaletteAction::SplitDown,
            "Split Down",
            "Open a terminal below the current pane",
            "⌘⇧D",
        ),
        (
            PaletteAction::ToggleZoomPane,
            zoom_title,
            zoom_detail,
            "⌘⇧↩",
        ),
        (
            PaletteAction::EqualizeSplits,
            "Equalize Splits",
            "Reset all split ratios in active tab to 50/50",
            "⌘⌥=",
        ),
        (
            PaletteAction::GrowSplit,
            "Grow Focused Split",
            "Increase focused split pane ratio",
            "⌘⌥]",
        ),
        (
            PaletteAction::ShrinkSplit,
            "Shrink Focused Split",
            "Decrease focused split pane ratio",
            "⌘⌥[",
        ),
        (
            PaletteAction::SwapPaneLeft,
            "Swap Pane Left",
            "Swap focused pane with neighbor to the left",
            "⌃⌥←",
        ),
        (
            PaletteAction::SwapPaneRight,
            "Swap Pane Right",
            "Swap focused pane with neighbor to the right",
            "⌃⌥→",
        ),
        (
            PaletteAction::SwapPaneUp,
            "Swap Pane Up",
            "Swap focused pane with neighbor above",
            "⌃⌥↑",
        ),
        (
            PaletteAction::SwapPaneDown,
            "Swap Pane Down",
            "Swap focused pane with neighbor below",
            "⌃⌥↓",
        ),
        (
            PaletteAction::RenameTab,
            "Rename Tab",
            "Set or clear custom title for active tab",
            "Tab",
        ),
        (
            PaletteAction::TogglePinTab,
            "Toggle Pin Tab",
            pin_detail,
            "Tab",
        ),
        (
            PaletteAction::MoveTabLeft,
            "Move Tab Left",
            "Reorder active tab one slot to the left",
            "Tab",
        ),
        (
            PaletteAction::MoveTabRight,
            "Move Tab Right",
            "Reorder active tab one slot to the right",
            "Tab",
        ),
        (
            PaletteAction::ParkTab,
            "Park Tab",
            "Stash active tab out of tab bar (keep sessions running)",
            "Tab",
        ),
        (
            PaletteAction::RestoreParkedTab,
            "Restore Parked Tab",
            restore_parked_detail,
            "Tab",
        ),
        (
            PaletteAction::ClosePane,
            "Close Pane (Detach)",
            "Detach focused pane while keeping daemon session running",
            "⌘W",
        ),
        (
            PaletteAction::CloseTab,
            "Close Tab (Detach)",
            "Detach active tab while keeping daemon sessions running",
            "⌘⇧W",
        ),
        (
            PaletteAction::KillPane,
            "Kill Pane Session (Terminate)",
            "Terminate PTY process and close focused pane",
            "⌘⌥W",
        ),
        (
            PaletteAction::ToggleInspector,
            "Toggle Inspector",
            "Show or hide session details",
            "⌘I",
        ),
        (
            PaletteAction::ToggleHistory,
            "Open History",
            "Search sessions and revive teams",
            "⌘Y",
        ),
        (
            PaletteAction::ToggleAgents,
            "Open Agents",
            "Browse agents and Needs You",
            "⌘⇧A",
        ),
        (
            PaletteAction::JumpToNeedsYou,
            "Jump to Oldest Needs You",
            "Focus the agent waiting longest",
            "⌘⇧U",
        ),
        (
            PaletteAction::ToggleSidebar,
            "Toggle Sidebar",
            "Show or hide workspace navigation",
            "⌘B",
        ),
        (
            PaletteAction::NextTab,
            "Next Tab",
            "Focus the next workspace tab",
            "⌘⇧]",
        ),
        (
            PaletteAction::PreviousTab,
            "Previous Tab",
            "Focus the previous workspace tab",
            "⌘⇧[",
        ),
        (
            PaletteAction::NextAgent,
            "Next Agent",
            "Focus the next session",
            "⌘]",
        ),
        (
            PaletteAction::PreviousAgent,
            "Previous Agent",
            "Focus the previous session",
            "⌘[",
        ),
        (
            PaletteAction::FindInTerminal,
            "Find in Terminal",
            "Search scrollback and output in focused pane",
            "⌘⇧F",
        ),
        (
            PaletteAction::ClearTerminal,
            "Clear Terminal",
            "Clear screen and scrollback in focused pane",
            "⌘K",
        ),
        (
            PaletteAction::ZoomIn,
            "Zoom In",
            "Increase terminal font size",
            "⌘+",
        ),
        (
            PaletteAction::ZoomOut,
            "Zoom Out",
            "Decrease terminal font size",
            "⌘-",
        ),
        (
            PaletteAction::ResetFontSize,
            "Reset Font Size",
            "Reset terminal font size to default",
            "⌘0",
        ),
        (
            PaletteAction::Refresh,
            "Refresh Sessions",
            "Reload sessions and team history",
            "⌘R",
        ),
    ];
    let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    actions
        .into_iter()
        .filter(|(_, title, detail, shortcut)| {
            query_matches(&terms, title, &format!("{detail} {shortcut}"))
        })
        .map(|(action, title, detail, shortcut)| PaletteResult {
            title: title.to_owned(),
            detail: format!("{detail} · {shortcut}"),
            badge: "Action",
            target: PaletteTarget::Action(action),
        })
        .collect()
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

pub(super) fn button(id: impl Into<SharedString>, label: impl IntoElement) -> gpui::Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    let target = id.to_string();
    super::with_hit_target(
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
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
            .child(label),
        target,
    )
}

pub(super) fn setting_row(
    id: &'static str,
    label: &'static str,
    checked: bool,
    cx: &mut Context<WellsAppView>,
    update: fn(&mut WellsAppView),
) -> gpui::Stateful<Div> {
    button(
        id,
        format!("{}  {}", if checked { "✓" } else { "○" }, label),
    )
    .debug_selector(move || id.into())
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(cx.listener(move |view, _, _, cx| {
        update(view);
        view.save_layout();
        cx.notify();
    }))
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
        button(format!("{id}-close"), "Close").on_click(cx.listener(move |view, _, window, cx| {
            close(view);
            view.focus_handle.focus(window, cx);
            cx.notify();
        }));
    // Callers append their content to this panel. The shared overlay builder in
    // ui.rs supplies the click barrier around every workspace modal.
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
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
                .debug_selector(|| "workspace-palette-input".to_owned())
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

    #[test]
    fn dashboards_and_workflows_only_appear_for_explicit_searches() {
        let dashboard = Destination::Surface(Surface::Dashboard("team".to_owned()));
        let workflow = Destination::Surface(Surface::Workflow("team".to_owned()));
        let terminal = Destination::Terminal("session".to_owned());
        assert!(!view_is_explicit(&dashboard, false, false));
        assert!(!view_is_explicit(&workflow, false, false));
        assert!(view_is_explicit(&dashboard, true, false));
        assert!(view_is_explicit(&workflow, false, true));
        assert!(view_is_explicit(&terminal, false, false));
    }

    #[test]
    fn result_insertion_deduplicates_the_same_destination_and_keeps_priority_order() {
        let target = PaletteTarget::Destination(Destination::Terminal("session".to_owned()));
        let mut results = Vec::new();
        let mut seen = HashSet::new();
        insert_unique_result(
            &mut results,
            &mut seen,
            PaletteResult {
                title: "Needs You".to_owned(),
                detail: "oldest".to_owned(),
                badge: "Needs You",
                target: target.clone(),
            },
        );
        insert_unique_result(
            &mut results,
            &mut seen,
            PaletteResult {
                title: "Recent terminal".to_owned(),
                detail: "duplicate".to_owned(),
                badge: "Terminal",
                target,
            },
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Needs You");
    }

    #[test]
    fn action_search_is_filtered_by_verb_and_shortcut() {
        let split = palette_actions("split");
        assert!(split.iter().any(|action| action.title == "Split Right"));
        assert!(split.iter().any(|action| action.title == "Split Down"));
        assert!(split.iter().any(|action| action.title == "Equalize Splits"));
        let history = palette_actions("⌘Y");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "Open History");
        let all = palette_actions("");
        for expected in [
            "Open Agents",
            "Jump to Oldest Needs You",
            "New Tab",
            "New Claude Tab",
            "Zoom Pane",
            "Equalize Splits",
            "Swap Pane Left",
            "Swap Pane Right",
            "Swap Pane Up",
            "Swap Pane Down",
            "Rename Tab",
            "Toggle Pin Tab",
            "Park Tab",
            "Restore Parked Tab",
            "Close Pane (Detach)",
            "Close Tab (Detach)",
            "Kill Pane Session (Terminate)",
            "Toggle Sidebar",
            "Next Tab",
            "Previous Tab",
            "Next Agent",
            "Previous Agent",
        ] {
            assert!(
                all.iter().any(|action| action.title == expected),
                "missing expected action `{expected}`"
            );
        }
        let zoomed_actions = palette_actions_with_context("zoom", true, false, 0);
        assert!(
            zoomed_actions
                .iter()
                .any(|action| action.title == "Unzoom Pane")
        );
    }

    #[test]
    fn greater_than_switches_go_palette_to_action_mode() {
        let mut palette = Palette::default();
        palette.insert("> split");
        assert_eq!(palette.mode, PaletteMode::Actions);
        assert_eq!(palette.query, "split");
        assert!(query_matches(
            &["codex".to_owned(), "work".to_owned()],
            "Codex",
            "/work/project"
        ));
        assert!(!query_matches(
            &["codex".to_owned(), "other".to_owned()],
            "Codex",
            "/work/project"
        ));
    }

    #[test]
    fn same_named_teams_get_distinct_human_labels() {
        let teams = [
            Team {
                id: Some("opaque-a"),
                name: "Build",
                cwd: Some("/work/one"),
                members: Vec::new(),
                running: 0,
                needs_attention: 0,
            },
            Team {
                id: Some("opaque-b"),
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

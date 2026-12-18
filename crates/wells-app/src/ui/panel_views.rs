//! Space tree and agent list panels (F49): navigation views over Spaces, tabs, panes and
//! every local or remote agent.

use std::collections::BTreeMap;

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::team_workspace::button;
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::layout::PaneId;
use crate::panels::{
    AgentPhase, AgentRow, PaneNode, SpaceNode, TabNode, build_agent_rows, build_space_tree,
};

fn phase_color(chrome: &ThemePalette, phase: Option<AgentPhase>) -> u32 {
    match phase {
        Some(AgentPhase::NeedsYou) => chrome.accent_amber,
        Some(AgentPhase::Working) => chrome.accent_emerald,
        Some(AgentPhase::Idle) => chrome.accent,
        Some(AgentPhase::Exited) | None => chrome.text_muted,
    }
}

fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(7.0))
        .rounded_full()
        .bg(rgb(color))
}

fn nav_row(chrome: ThemePalette, selector: String, indent: f32, active: bool) -> Stateful<Div> {
    div()
        .id(selector)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .pl(px(12.0 + indent))
        .pr_3()
        .py(px(3.0))
        .text_xs()
        .cursor_pointer()
        .when(active, |row| row.bg(rgb(chrome.bg_active)))
        .hover(move |row| row.bg(rgb(chrome.bg_hover)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

impl WellsAppView {
    fn machine_labels(&self) -> BTreeMap<String, String> {
        self.remote
            .statuses()
            .map(|(alias, status)| (alias.to_ascii_lowercase(), status.label()))
            .collect()
    }

    pub(super) fn select_space_tab(&mut self, space: usize, tab: usize) {
        if self.state.layout.active_space != space {
            self.select_workspace_space(space);
        }
        self.select_workspace_tab(tab);
    }

    pub(super) fn focus_tree_pane(&mut self, space: usize, tab: usize, pane: PaneId) {
        self.select_space_tab(space, tab);
        self.state.layout.focus_pane(pane);
        if let Some(id) = self
            .state
            .layout
            .active_local_session_id()
            .map(str::to_owned)
        {
            self.state.mark_session_read(&id);
        }
        self.save_layout();
        self.sync_pane_attachments();
        self.request_inspector_refresh(false);
    }

    pub(super) fn render_spaces_body(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().py_1();
        for space in build_space_tree(&self.state, &self.machine_labels()) {
            body = body.child(self.render_space_node(&space, cx));
            for tab in &space.tabs {
                body = body.child(self.render_tab_node(space.index, tab, cx));
                for pane in &tab.panes {
                    body = body.child(self.render_pane_node(space.index, tab.index, pane, cx));
                }
            }
        }
        body
    }

    fn render_space_node(&self, space: &SpaceNode, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("space-node-{}", space.index);
        let index = space.index;
        let detail = match (&space.machine, &space.machine_state) {
            (Some(alias), Some(state)) => format!("{alias} · {state}"),
            _ => format!("{} session(s)", space.session_count()),
        };
        let row = nav_row(chrome, selector.clone(), 0.0, space.active)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_workspace_space(index);
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(space.name.clone()),
            )
            .child(div().text_color(rgb(chrome.text_muted)).child(detail));
        with_hit_target(row, selector)
    }

    fn render_tab_node(
        &self,
        space: usize,
        tab: &TabNode,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("tab-node-{space}-{}", tab.index);
        let index = tab.index;
        let row = nav_row(chrome, selector.clone(), 12.0, tab.active)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_space_tab(space, index);
                cx.notify();
            }))
            .child(div().flex_1().child(tab.title.clone()))
            .child(
                div()
                    .text_color(rgb(chrome.text_muted))
                    .child(format!("{} pane(s)", tab.panes.len())),
            );
        with_hit_target(row, selector)
    }

    fn render_pane_node(
        &self,
        space: usize,
        tab: usize,
        pane: &PaneNode,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("pane-node-{}", pane.pane.0);
        let pane_id = pane.pane;
        let state = match (pane.phase, pane.missing) {
            (Some(phase), _) => phase.label().to_owned(),
            (None, true) => "no longer available".to_owned(),
            (None, false) => String::new(),
        };
        let row = nav_row(chrome, selector.clone(), 24.0, pane.focused)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.focus_tree_pane(space, tab, pane_id);
                cx.notify();
            }))
            .child(dot(phase_color(&chrome, pane.phase)))
            .child(div().flex_1().child(pane.label.clone()))
            .child(div().text_color(rgb(chrome.text_muted)).child(state));
        with_hit_target(row, selector)
    }

    pub(super) fn render_agents_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let filter = self.panels.agent_filter;
        let rows = build_agent_rows(&self.state, filter);
        let toggle = button(chrome, "agents-filter", format!("Show: {}", filter.label()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.panels.agent_filter = view.panels.agent_filter.next();
                cx.notify();
            }));
        let mut body = div()
            .flex()
            .flex_col()
            .py_1()
            .child(div().px_3().pb_1().flex().child(toggle));
        if rows.is_empty() {
            let empty = div()
                .px_3()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child("No agents");
            return body.child(with_hit_target(empty, "agents-empty"));
        }
        for row in &rows {
            body = body.child(self.render_agent_row(row, cx));
        }
        body
    }

    fn open_agent(&mut self, row: &AgentRow) {
        if row.key.scope.is_local() {
            self.jump_to_session(&row.key.id);
        } else {
            self.open_remote_session(row.key.clone());
        }
    }

    fn render_agent_row(&self, row: &AgentRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("agent-row-{}", row.key.qualified());
        let mut detail: Vec<String> = vec![row.phase.label().to_owned()];
        detail.extend(row.team.clone());
        detail.extend(row.machine.clone());
        if !row.mounted {
            detail.push("background".to_owned());
        }
        let clicked = row.clone();
        let pinned = row.key.clone();
        let output = button(
            chrome,
            format!("agent-output-{}", row.key.qualified()),
            "Output",
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |view, _, _, cx| {
            cx.stop_propagation();
            view.pin_output(Some(pinned.clone()));
            let _ = view.focus_panel(crate::layout_profiles::PANEL_OUTPUT);
            cx.notify();
        }));
        let name = if row.unread {
            format!("● {}", row.name)
        } else {
            row.name.clone()
        };
        let line = nav_row(chrome, selector.clone(), 0.0, false)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_agent(&clicked);
                cx.notify();
            }))
            .child(dot(phase_color(&chrome, Some(row.phase))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(div().text_sm().child(name))
                    .child(
                        div()
                            .text_color(rgb(chrome.text_muted))
                            .child(detail.join(" · ")),
                    ),
            )
            .child(output);
        with_hit_target(line, selector)
    }
}

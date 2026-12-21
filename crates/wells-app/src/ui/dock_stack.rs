//! Draws each dock as an ordered stack of panels (F49, ADR-0036): built-in panels, the
//! F49 panels and approved extension panels share one column (left/right) or row (bottom).

use std::collections::HashSet;

use gpui::{AnyElement, Context, Div, MouseButton, div, prelude::*, px, rgb};

use super::{WellsAppView, space_scope, team_model, with_hit_target};
use crate::layout_profiles::{
    DockSlot, PANEL_AGENTS, PANEL_DEVTOOLS, PANEL_GIT, PANEL_INBOX, PANEL_INSPECTOR, PANEL_OUTPUT,
    PANEL_QUICK_REPLY, PANEL_RADAR, PANEL_SPACES, PANEL_TEAMS,
};

const HEADER_PX: f32 = 28.0;
const TITLEBAR_PX: f32 = 43.0;
const COMPACT_SIDEBAR_PX: f32 = 220.0;
const BOTTOM_MIN_PX: f32 = 80.0;

fn is_legacy(id: &str) -> bool {
    [PANEL_TEAMS, PANEL_INSPECTOR, PANEL_QUICK_REPLY].contains(&id)
}

impl WellsAppView {
    pub(super) fn sidebar_teams(&self) -> Vec<team_model::Team<'_>> {
        let space = self.state.layout.active_space();
        let mounted: HashSet<String> = space.session_ids().into_iter().collect();
        if space.scope().is_local() {
            space_scope::teams_in_space(
                team_model::teams(&self.state, &self.native_activity),
                space.default_cwd.as_deref(),
                &mounted,
            )
            .into_iter()
            .filter(|team| team.id.is_none() || team.running > 0)
            .collect()
        } else {
            Vec::new()
        }
    }

    fn render_teams_panel(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let teams = self.sidebar_teams();
        self.render_team_sidebar(&teams, compact, cx)
    }

    fn panel_title(&self, id: &str) -> String {
        self.layouts
            .profiles
            .registry()
            .get(id)
            .map_or_else(|| id.to_owned(), |spec| spec.title.clone())
    }

    fn render_panel_header(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let collapsed = self.panels.collapsed.contains(id);
        let toggle_id = id.to_owned();
        let selector = format!("panel-collapse-{id}");
        let toggle = div()
            .id(selector.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_panel_collapsed(&toggle_id);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(10.0))
                    .text_color(rgb(chrome.text_muted))
                    .child(if collapsed { "▸" } else { "▾" }),
            )
            .child(self.panel_title(id).to_uppercase());
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(px(HEADER_PX))
            .px_3()
            .gap_2()
            .text_xs()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(chrome.text_secondary))
            .bg(rgb(chrome.bg_elevated))
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .border_t_1()
            .border_color(rgb(chrome.border))
            .child(with_hit_target(toggle, selector))
            .when(id == PANEL_INBOX, |row| {
                row.child(self.render_inbox_controls(cx))
            });
        with_hit_target(header, format!("panel-header-{id}"))
    }

    fn render_panel_body(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        Some(match id {
            PANEL_SPACES => self.render_spaces_body(cx),
            PANEL_AGENTS => self.render_agents_body(cx),
            PANEL_GIT => self.render_git_body(cx),
            PANEL_OUTPUT => self.render_output_body(cx),
            PANEL_INBOX => self.render_inbox_body(cx),
            PANEL_DEVTOOLS => self.render_devtools_panel_body(cx),
            PANEL_RADAR => self.render_radar_body(cx),
            _ => return None,
        })
    }

    fn content_sized(&self, id: &str) -> bool {
        id == PANEL_RADAR
            && DockSlot::ALL.into_iter().any(|slot| {
                let panels = self.dock_panels(slot);
                panels.len() > 1 && panels.iter().any(|p| p == id)
            })
    }

    fn render_content_panel(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = self.panels.collapsed.contains(id);
        let mut panel = div()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden();
        panel = if collapsed {
            panel.flex_none()
        } else if self.content_sized(id) {
            panel.flex_none().max_h(gpui::relative(0.45))
        } else {
            panel.flex_1()
        };
        if let Some((view, decl)) = self.extension_panel(id) {
            let scroll = div()
                .id(format!("dock-scroll-{id}"))
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(self.render_extension_panel(id, view, decl, cx));
            return panel.flex_1().child(scroll).into_any_element();
        }
        panel = panel.child(self.render_panel_header(id, cx));
        if !collapsed && let Some(body) = self.render_panel_body(id, cx) {
            let scroll = div()
                .id(format!("dock-scroll-{id}"))
                .when(!self.content_sized(id), |scroll| scroll.flex_1())
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(body);
            panel = panel.child(scroll);
        }
        with_hit_target(panel, format!("dock-panel-{id}")).into_any_element()
    }

    fn render_stacked_panel(&self, id: &str, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let legacy = match id {
            PANEL_TEAMS => self.render_teams_panel(compact, cx),
            PANEL_INSPECTOR => self.render_inspector_panel(cx),
            _ => return self.render_content_panel(id, cx),
        };
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(legacy)
            .into_any_element()
    }

    /// Left or right dock; `None` when it is closed or holds nothing drawable.
    pub(super) fn render_side_dock(
        &self,
        slot: DockSlot,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let panels = self.dock_panels(slot);
        let first = panels.first()?;
        if panels.len() == 1 && first == PANEL_TEAMS {
            return Some(self.render_teams_panel(compact, cx));
        }
        if panels.len() == 1 && first == PANEL_INSPECTOR {
            return Some(self.render_inspector_panel(cx));
        }
        let chrome = self.workspace_chrome();
        let width = if compact && slot == DockSlot::Left {
            COMPACT_SIDEBAR_PX
        } else {
            self.dock_size(slot)
        };
        let mut column = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(rgb(chrome.bg_surface))
            .border_color(rgb(chrome.border));
        column = match slot {
            DockSlot::Left => column.border_r_1(),
            _ => column.border_l_1(),
        };
        if slot == DockSlot::Left && first != PANEL_TEAMS {
            column = column.child(div().flex_none().h(px(TITLEBAR_PX)));
        }
        for id in &panels {
            column = column.child(self.render_stacked_panel(id, compact, cx));
        }
        Some(with_hit_target(column, format!("dock-{}", slot.id())))
    }

    /// Bottom dock: Quick Reply keeps its bar; other panels share one row of the dock height.
    pub(super) fn render_bottom_dock(&self, compact: bool, cx: &mut Context<Self>) -> Option<Div> {
        let panels = self.dock_panels(DockSlot::Bottom);
        if panels.is_empty() {
            return None;
        }
        let chrome = self.workspace_chrome();
        let content: Vec<&String> = panels.iter().filter(|id| !is_legacy(id)).collect();
        let all_collapsed = content.iter().all(|id| self.panels.collapsed.contains(*id));
        let mut row = div()
            .flex()
            .flex_row()
            .w_full()
            .flex_none()
            .bg(rgb(chrome.bg_surface))
            .border_t_1()
            .border_color(rgb(chrome.border));
        if !all_collapsed {
            row = row.h(px(self.dock_size(DockSlot::Bottom).max(BOTTOM_MIN_PX)));
        }
        for id in &content {
            let cell = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .border_r_1()
                .border_color(rgb(chrome.border))
                .child(self.render_content_panel(id, cx));
            row = row.child(cell);
        }
        let mut row = Some(with_hit_target(row, "dock-bottom"));
        let mut column = div().flex().flex_col().w_full();
        for id in &panels {
            if id == PANEL_QUICK_REPLY {
                column = column.child(self.render_quick_reply_bar(compact, cx));
            } else if let Some(row) = row.take() {
                column = column.child(row);
            }
        }
        Some(column)
    }
}

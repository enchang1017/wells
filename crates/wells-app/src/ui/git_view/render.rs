use gpui::{
    Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent, SharedString, Stateful,
    div, prelude::*, px, rgb,
};

use super::super::{WellsAppView, with_hit_target};
use super::widgets::note;
use super::{Drag, GitMode, Handle};

const fn handle_id(handle: Handle) -> &'static str {
    match handle {
        Handle::Sidebar => "git-split-sidebar",
        Handle::Detail => "git-split-detail",
        Handle::Changes => "git-split-changes",
        Handle::Graph => "git-col-graph",
        Handle::Author => "git-col-author",
        Handle::Date => "git-col-date",
        Handle::Sha => "git-col-sha",
    }
}

const fn grows_right(handle: Handle) -> bool {
    matches!(handle, Handle::Sidebar | Handle::Changes | Handle::Graph)
}

impl WellsAppView {
    pub(super) fn splitter(&self, handle: Handle, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let id = handle_id(handle);
        let dragging = self
            .panels
            .workbench
            .drag
            .is_some_and(|d| d.handle == handle);
        with_hit_target(
            div()
                .id(SharedString::from(id))
                .flex_none()
                .cursor(CursorStyle::ResizeColumn)
                .when(dragging, |h| h.bg(rgb(chrome.accent)))
                .hover(move |h| h.bg(rgb(chrome.accent)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        view.start_git_drag(handle, event.position.x.as_f32());
                        cx.notify();
                    }),
                ),
            id,
        )
    }

    pub(in crate::ui) fn start_git_drag(&mut self, handle: Handle, x: f32) {
        let bench = &self.panels.workbench;
        let start = match handle {
            Handle::Graph => bench
                .log()
                .map_or(bench.widths.graph, |log| self.git_graph_width(log)),
            other => bench.widths.get(other),
        };
        self.panels.workbench.drag = Some(Drag {
            handle,
            start_x: x,
            start,
        });
    }

    pub(in crate::ui) fn drag_git_splitter(&mut self, x: f32) -> bool {
        let bench = &mut self.panels.workbench;
        let Some(drag) = bench.drag else {
            return false;
        };
        let delta = x - drag.start_x;
        let value = if grows_right(drag.handle) {
            drag.start + delta
        } else {
            drag.start - delta
        };
        bench.widths = bench.widths.with(drag.handle, value);
        true
    }

    fn render_columns_body(&self, cx: &mut Context<Self>) -> Div {
        let bench = &self.panels.workbench;
        let widths = bench.widths;
        let center = if bench.diff.is_some() {
            self.render_diff_pane(cx)
        } else {
            self.render_graph_pane(cx)
        };
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .child(
                self.render_git_sidebar(cx)
                    .w(px(widths.sidebar))
                    .flex_none(),
            )
            .child(self.splitter(Handle::Sidebar, cx).w(px(5.0)).h_full())
            .child(center)
            .child(self.splitter(Handle::Detail, cx).w(px(5.0)).h_full())
            .child(self.render_git_detail(cx).w(px(widths.detail)).flex_none())
    }

    fn track_git_drag(&self, el: Div, cx: &mut Context<Self>) -> Div {
        el.on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
            if event.pressed_button != Some(MouseButton::Left) {
                if view.panels.workbench.drag.take().is_some() {
                    cx.notify();
                }
                return;
            }
            if view.drag_git_splitter(event.position.x.as_f32()) {
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|view, _, _, cx| {
                if view.panels.workbench.drag.take().is_some() {
                    cx.notify();
                }
            }),
        )
    }

    pub(in crate::ui) fn render_git_content(&self, cx: &mut Context<Self>) -> Div {
        let content = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .children(self.render_git_running(cx))
            .children(self.render_git_report(cx))
            .children(self.render_conflict_banner(cx))
            .child(self.render_workbench_body(cx));
        self.track_git_drag(content, cx)
    }

    pub(in crate::ui) fn render_git_workbench(
        &self,
        team: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        with_hit_target(
            div().flex_1().min_h(px(0.0)).flex().flex_col().relative(),
            "git-view",
        )
        .child(self.render_git_toolbar(team, cx))
        .child(self.render_git_content(cx))
        .children(self.render_git_overlays(cx))
    }

    fn render_workbench_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        match (&bench.snapshot, &bench.not_repo) {
            (None, _) => note(chrome, "git-view-note", "Reading git status…"),
            (Some(Err(_)), Some(not_repo)) => self.render_not_repo(not_repo, cx),
            (Some(Err(err)), None) => note(chrome, "git-view-note", err.clone()),
            (Some(Ok(_)), _) if bench.mode == GitMode::Changes => self.render_changes_body(cx),
            (Some(Ok(_)), _) => self.render_columns_body(cx),
        }
    }
}

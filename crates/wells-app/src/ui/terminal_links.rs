use gpui::{Context, Div, ModifiersChangedEvent, Pixels, Point, Window, div, prelude::*, px, rgb};

use super::WellsAppView;
use crate::layout::PaneId;
use crate::terminal::{DetectedLink, LinkKind, TERMINAL_PADDING_PX, resolve_link_target};
use crate::terminal_links::{LinkHit, LinkSegment, link_hit_at};

#[cfg(not(test))]
const OPEN_BIN: &str = "/usr/bin/open";
const UNDERLINE_PX: f32 = 1.0;

#[derive(Debug, Default)]
pub(super) struct LinkHoverState {
    pointer: Option<(PaneId, Point<Pixels>)>,
    hit: Option<(PaneId, LinkHit)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct UnderlineRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
}

pub(super) fn underline_rects(
    segments: &[LinkSegment],
    offset_y: f32,
    viewport_h: f32,
    line_h: f32,
    char_w: f32,
) -> Vec<UnderlineRect> {
    segments
        .iter()
        .map(|s| UnderlineRect {
            left: TERMINAL_PADDING_PX + s.start_col as f32 * char_w,
            top: TERMINAL_PADDING_PX + (s.line as f32 + 1.0) * line_h + offset_y - 2.0,
            width: (s.end_col - s.start_col) as f32 * char_w,
        })
        .filter(|r| r.top >= 0.0 && r.top < viewport_h)
        .collect()
}

pub(super) fn open_outcome(result: std::io::Result<std::process::Output>) -> Result<(), String> {
    let output = result.map_err(|err| err.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(if stderr.is_empty() {
        output.status.to_string()
    } else {
        stderr
    })
}

impl WellsAppView {
    pub(super) fn link_hit_at_window_pos(
        &self,
        pane_id: PaneId,
        pos: Point<Pixels>,
    ) -> Option<LinkHit> {
        let rt = self.panes.get(&pane_id)?;
        let bounds = rt.scroll_handle.bounds();
        if !bounds.contains(&pos) {
            return None;
        }
        let content_x = (pos.x - bounds.origin.x).as_f32() - TERMINAL_PADDING_PX;
        let content_y = (pos.y - bounds.origin.y).as_f32()
            - TERMINAL_PADDING_PX
            - rt.scroll_handle.offset().y.as_f32();
        let content_h = rt.grid.rendered_line_count() as f32 * self.terminal_line_height;
        if content_x < 0.0 || content_y < 0.0 || content_y >= content_h {
            return None;
        }
        let cell = self.pane_cell_from_window_pos(pane_id, pos, false);
        let lines = rt.grid.rendered_lines();
        link_hit_at(&lines, usize::from(rt.grid.size().0), cell)
    }

    pub(super) fn hovered_link(&self, pane_id: PaneId) -> Option<&LinkHit> {
        self.link_hover
            .hit
            .as_ref()
            .filter(|(pane, _)| *pane == pane_id)
            .map(|(_, hit)| hit)
    }

    pub(super) fn update_link_hover(
        &mut self,
        pane_id: PaneId,
        pos: Point<Pixels>,
        cmd: bool,
        cx: &mut Context<Self>,
    ) {
        self.link_hover.pointer = Some((pane_id, pos));
        self.refresh_link_hover(cmd, cx);
    }

    pub(super) fn handle_link_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_link_hover(event.modifiers.platform, cx);
    }

    pub(super) fn clear_link_hover(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        if self
            .link_hover
            .pointer
            .is_some_and(|(pane, _)| pane == pane_id)
        {
            self.link_hover.pointer = None;
        }
        if self.hovered_link(pane_id).is_some() {
            self.link_hover.hit = None;
            cx.notify();
        }
    }

    fn refresh_link_hover(&mut self, cmd: bool, cx: &mut Context<Self>) {
        let next = cmd
            .then_some(self.link_hover.pointer)
            .flatten()
            .and_then(|(pane, pos)| {
                self.link_hit_at_window_pos(pane, pos)
                    .map(|hit| (pane, hit))
            });
        if next != self.link_hover.hit {
            self.link_hover.hit = next;
            cx.notify();
        }
    }

    pub(super) fn render_link_underlines(&self, pane_id: PaneId, accent: u32) -> Vec<Div> {
        let (Some(hit), Some(rt)) = (self.hovered_link(pane_id), self.panes.get(&pane_id)) else {
            return Vec::new();
        };
        underline_rects(
            &hit.segments,
            rt.scroll_handle.offset().y.as_f32(),
            rt.scroll_handle.bounds().size.height.as_f32(),
            self.terminal_line_height,
            self.terminal_char_width,
        )
        .into_iter()
        .map(|r| {
            div()
                .absolute()
                .left(px(r.left))
                .top(px(r.top))
                .w(px(r.width))
                .h(px(UNDERLINE_PX))
                .bg(rgb(accent))
        })
        .collect()
    }

    pub(super) fn open_link_at(
        &mut self,
        pane_id: PaneId,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(hit) = self.link_hit_at_window_pos(pane_id, pos) else {
            return false;
        };
        let cwd = self
            .state
            .layout
            .session_for_pane(pane_id)
            .and_then(|sid| self.state.session_by_id(sid))
            .map(|s| s.cwd.clone());
        self.link_hover.hit = None;
        self.open_detected_link(&hit.link, cwd.as_deref(), cx);
        true
    }

    fn open_detected_link(
        &mut self,
        link: &DetectedLink,
        session_cwd: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if matches!(link.kind, LinkKind::SessionAddress { .. }) {
            self.jump_to_session_address(&link.text);
            return;
        }
        let target = resolve_link_target(link, session_cwd);
        if target.starts_with('-') {
            self.state.status_banner = Some(format!("Couldn't open {}", link.text));
            return;
        }
        self.state.status_banner = Some(format!("Opened {}", link.text));
        self.launch_link(target, link.text.clone(), cx);
    }

    #[cfg(test)]
    fn launch_link(&mut self, target: String, _label: String, _cx: &mut Context<Self>) {
        self.opened_links.borrow_mut().push(target);
    }

    #[cfg(not(test))]
    fn launch_link(&mut self, target: String, label: String, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            open_outcome(
                std::process::Command::new(OPEN_BIN)
                    .arg(&target)
                    .stdin(std::process::Stdio::null())
                    .output(),
            )
        });
        cx.spawn(async move |this, cx| {
            if let Err(message) = task.await {
                this.update(cx, |view, cx| {
                    view.state.status_banner = Some(format!("Couldn't open {label}: {message}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

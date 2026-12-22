use gpui::Stateful;

use super::*;

impl WellsAppView {
    pub(super) fn pane_copy_button(
        &self,
        pane_id: PaneId,
        chrome: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("pane-copy-btn-{}", pane_id.0);
        let debug = selector.clone();
        with_hit_target(
            pane_pill(chrome, &selector, 0x24, 0x77, 0x38)
                .debug_selector(move || debug.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle.focus(window, cx);
                    view.state.layout.focus_pane(pane_id);
                    if view.copy_pane_selection(pane_id, cx) {
                        cx.notify();
                    }
                }))
                .child("Copy ⌘C"),
            selector,
        )
    }

    pub(super) fn pane_bottom_button(
        &self,
        pane_id: PaneId,
        chrome: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("pane-bottom-btn-{}", pane_id.0);
        let debug = selector.clone();
        with_hit_target(
            pane_pill(chrome, &selector, 0x1F, 0x66, 0x33)
                .debug_selector(move || debug.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle.focus(window, cx);
                    view.state.layout.focus_pane(pane_id);
                    view.snap_pane_to_bottom(pane_id);
                    cx.notify();
                }))
                .child("↓ Bottom"),
            selector,
        )
    }

    pub(super) fn render_pane_float_actions(
        &self,
        pane_id: PaneId,
        chrome: ThemePalette,
        follow_tail: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let copy = self.has_non_empty_selection(pane_id);
        if !copy && follow_tail {
            return None;
        }
        Some(
            div()
                .absolute()
                .top(px(8.0))
                .right(px(14.0))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .when(copy, |row| {
                    row.child(self.pane_copy_button(pane_id, chrome, cx))
                })
                .when(!follow_tail, |row| {
                    row.child(self.pane_bottom_button(pane_id, chrome, cx))
                }),
        )
    }
}

fn pane_pill(chrome: ThemePalette, id: &str, bg: u8, border: u8, hover: u8) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(id.to_owned())))
        .px_2()
        .py(px(1.0))
        .rounded_full()
        .bg(rgba(chrome.sky_tint(bg)))
        .border_1()
        .border_color(rgba(chrome.sky_tint(border)))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(chrome.accent))
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(chrome.sky_tint(hover))))
}

use gpui::{Context, Div, FontWeight, IntoElement, MouseButton, div, prelude::*, px, rgb};

use super::{WellsAppView, with_hit_target};

const RADAR_RAIL_PX: f32 = 300.0;
const RADAR_HEADER_PX: f32 = 34.0;

impl WellsAppView {
    pub(super) fn set_radar_open(&mut self, open: bool) {
        self.state.layout.radar_open = open;
        self.save_layout();
    }

    pub(super) fn toggle_radar(&mut self) {
        self.set_radar_open(!self.state.layout.radar_open);
    }

    pub(super) fn with_radar_rail(&self, content: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let row = div().flex_1().min_h(px(0.0)).flex().flex_row().child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(content),
        );
        if self.state.layout.radar_open {
            row.child(self.render_radar_rail(cx))
        } else {
            row
        }
    }

    fn render_radar_rail(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let rail = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(RADAR_RAIL_PX))
            .h_full()
            .bg(rgb(chrome.bg_surface))
            .border_l_1()
            .border_color(rgb(chrome.border))
            .child(self.render_radar_rail_header(cx))
            .child(
                div()
                    .id("radar-rail-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(self.render_radar_body(cx)),
            );
        with_hit_target(rail, "radar-rail")
    }

    fn render_radar_rail_header(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let close = div()
            .id("radar-close-btn")
            .px_2()
            .py(px(1.0))
            .rounded_sm()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(chrome.border))
            .text_xs()
            .text_color(rgb(chrome.text_secondary))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.set_radar_open(false);
                cx.notify();
            }))
            .child("✕");
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(RADAR_HEADER_PX))
            .px_3()
            .bg(rgb(chrome.bg_elevated))
            .border_b_1()
            .border_color(rgb(chrome.border))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(chrome.text_primary))
                    .child("RADAR"),
            )
            .child(with_hit_target(close, "radar-close-btn"))
    }
}

use gpui::{Bounds, Entity, Modifiers, Pixels, VisualTestContext, point, px};

use super::super::{HIT_TARGETS, WellsAppView};

const REVEAL_PAD: f32 = 16.0;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

pub(in crate::ui) fn target_bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

pub(in crate::ui) fn reveal_in_settings(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    selector: &str,
) {
    draw(cx);
    let Some(target) = target_bounds(selector) else {
        return;
    };
    view.update(cx, |v, cx| {
        let handle = &v.settings_page_scroll;
        let viewport = handle.bounds();
        let offset = handle.offset();
        let max = handle.max_offset();
        let inside_x = target.left() >= viewport.left() && target.right() <= viewport.right();
        if !inside_x {
            return;
        }
        let y = if target.bottom() > viewport.bottom() {
            offset.y - (target.bottom() - viewport.bottom()) - px(REVEAL_PAD)
        } else if target.top() < viewport.top() {
            offset.y + (viewport.top() - target.top()) + px(REVEAL_PAD)
        } else {
            return;
        };
        handle.set_offset(point(offset.x, y.max(-max.y).min(px(0.0))));
        cx.notify();
    });
    draw(cx);
}

pub(in crate::ui) fn click_in_settings(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    selector: &str,
) -> Bounds<Pixels> {
    reveal_in_settings(view, cx, selector);
    let target = target_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
    target
}

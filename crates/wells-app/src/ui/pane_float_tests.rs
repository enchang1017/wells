use super::*;
use crate::layout::PaneId;
use crate::terminal::{SelectionMode, TermCellPos, TermSelection};

fn pane_size(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    pane: PaneId,
) -> (u16, u16, f32) {
    view.read_with(cx, |v, _| {
        let rt = v.panes.get(&pane).expect("pane runtime");
        (
            rt.measured.0,
            rt.measured.1,
            rt.scroll_handle.bounds().size.height.as_f32(),
        )
    })
}

#[gpui::test]
fn selecting_or_scrolling_a_single_pane_keeps_the_terminal_size(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);
    let pane = view.update(cx, |v, cx| {
        let pane = v.state.layout.focused_pane_id();
        let rt = v.pane_runtime_mut(pane);
        let payload: String = (1..=80).map(|i| format!("ROW-{i:02}\r\n")).collect();
        rt.grid.feed(payload.as_bytes());
        cx.notify();
        pane
    });
    draw_frame(cx);
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        1
    );
    let before = pane_size(&view, cx, pane);

    view.update(cx, |v, cx| {
        v.pane_runtime_mut(pane).selection = Some(TermSelection {
            anchor: TermCellPos { line: 1, col: 0 },
            focus: TermCellPos { line: 2, col: 4 },
            mode: SelectionMode::Char,
        });
        cx.notify();
    });
    draw_frame(cx);
    draw_frame(cx);
    require_bounds(cx, &format!("pane-copy-btn-{}", pane.0));
    assert_eq!(
        pane_size(&view, cx, pane),
        before,
        "a selection must not resize the terminal"
    );

    view.update(cx, |v, cx| {
        v.pane_runtime_mut(pane).follow_tail = false;
        cx.notify();
    });
    draw_frame(cx);
    draw_frame(cx);
    require_bounds(cx, &format!("pane-bottom-btn-{}", pane.0));
    assert_eq!(
        pane_size(&view, cx, pane),
        before,
        "scrolling up must not resize the terminal"
    );
}

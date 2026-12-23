use std::os::unix::process::ExitStatusExt;

use super::*;
use crate::layout::PaneId;
use crate::terminal_links::LinkSegment;
use crate::ui::terminal_links::{UnderlineRect, open_outcome, underline_rects};

const LONG_URL_PATH: &str = "wells/pull/1234/files?diff=split&w=1&anchor=";

fn feed_pane(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    bytes: &[u8],
) -> PaneId {
    let pane = view.update(cx, |v, cx| {
        let pane = v.state.layout.focused_pane_id();
        let rt = v.pane_runtime_mut(pane);
        rt.grid.reset();
        rt.grid.feed(bytes);
        cx.notify();
        pane
    });
    draw_frame(cx);
    draw_frame(cx);
    pane
}

fn cell_point(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    pane: PaneId,
    line: usize,
    col: usize,
) -> gpui::Point<Pixels> {
    view.read_with(cx, |v, _| {
        let rt = v.panes.get(&pane).expect("pane runtime");
        let bounds = rt.scroll_handle.bounds();
        let offset_y = rt.scroll_handle.offset().y.as_f32();
        point(
            px(bounds.origin.x.as_f32()
                + crate::terminal::TERMINAL_PADDING_PX
                + (col as f32 + 0.5) * v.terminal_char_width),
            px(bounds.origin.y.as_f32()
                + crate::terminal::TERMINAL_PADDING_PX
                + (line as f32 + 0.5) * v.terminal_line_height
                + offset_y),
        )
    })
}

fn line_of(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    pane: PaneId,
    needle: &str,
) -> usize {
    view.read_with(cx, |v, _| {
        v.panes[&pane]
            .grid
            .rendered_lines()
            .iter()
            .position(|l| crate::terminal::line_plain_text(l).contains(needle))
            .expect("needle line")
    })
}

fn cmd() -> Modifiers {
    Modifiers {
        platform: true,
        ..Modifiers::none()
    }
}

fn move_to(cx: &mut VisualTestContext, position: gpui::Point<Pixels>, modifiers: Modifiers) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers,
    });
    draw_frame(cx);
}

fn cmd_click(cx: &mut VisualTestContext, position: gpui::Point<Pixels>) {
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers: cmd(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers: cmd(),
        click_count: 1,
    });
    draw_frame(cx);
}

fn hovered(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    pane: PaneId,
) -> Option<Vec<LinkSegment>> {
    view.read_with(cx, |v, _| {
        v.hovered_link(pane).map(|hit| hit.segments.clone())
    })
}

#[gpui::test]
fn cmd_hover_underlines_a_wrapped_url_and_cmd_click_opens_all_of_it(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);
    let url = format!("https://example.com/{}{}", LONG_URL_PATH, "z".repeat(300));
    let pane = feed_pane(&view, cx, format!("PR: {url}\r\n$ ").as_bytes());
    let first = line_of(&view, cx, pane, "PR: https://");
    let tail = cell_point(&view, cx, pane, first + 1, 3);

    move_to(cx, tail, Modifiers::none());
    assert!(hovered(&view, cx, pane).is_none(), "no underline without ⌘");

    move_to(cx, tail, cmd());
    let segments = hovered(&view, cx, pane).expect("⌘-hover marks the link");
    assert!(segments.len() >= 2, "wrapped link spans rows: {segments:?}");
    assert_eq!(segments[0].line, first);
    assert_eq!(segments[0].start_col, 4);

    cx.simulate_modifiers_change(Modifiers::none());
    draw_frame(cx);
    assert!(
        hovered(&view, cx, pane).is_none(),
        "releasing ⌘ clears the hover"
    );
    cx.simulate_modifiers_change(cmd());
    draw_frame(cx);
    assert!(
        hovered(&view, cx, pane).is_some(),
        "pressing ⌘ in place re-marks the link"
    );

    cmd_click(cx, tail);
    assert_eq!(
        view.read_with(cx, |v, _| v.opened_links.borrow().clone()),
        vec![url]
    );
    assert!(view.read_with(cx, |v, _| v.panes[&pane].selection.is_none()));

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn cmd_hover_and_click_join_a_claude_style_hard_wrapped_url(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);
    feed_pane(&view, cx, b"");
    let cols = view.read_with(cx, |v, _| {
        usize::from(v.panes[&v.state.layout.focused_pane_id()].grid.size().0)
    });
    let head = "https://example.com/";
    let first = format!("* Docs: {head}{}", "a".repeat(cols - 1 - 8 - head.len()));
    let middle = format!("  {}", "b".repeat(cols - 1 - 2));
    let url = format!(
        "{head}{}{}tail",
        "a".repeat(cols - 1 - 8 - head.len()),
        "b".repeat(cols - 3)
    );
    let pane = feed_pane(
        &view,
        cx,
        format!("top\r\n{first}\r\n{middle}\r\n  tail done\r\n").as_bytes(),
    );
    let row = line_of(&view, cx, pane, "* Docs: https://");
    let on_middle = cell_point(&view, cx, pane, row + 1, cols / 2);

    move_to(cx, on_middle, cmd());
    assert_eq!(
        hovered(&view, cx, pane),
        Some(vec![
            LinkSegment {
                line: row,
                start_col: 8,
                end_col: cols - 1
            },
            LinkSegment {
                line: row + 1,
                start_col: 2,
                end_col: cols - 1
            },
            LinkSegment {
                line: row + 2,
                start_col: 2,
                end_col: 6
            },
        ])
    );
    cmd_click(cx, on_middle);
    assert_eq!(
        view.read_with(cx, |v, _| v.opened_links.borrow().clone()),
        vec![url]
    );

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn cmd_click_on_an_osc8_link_opens_its_target_not_its_text(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);
    let target = "https://github.com/acme/wells/pull/12";
    let pane = feed_pane(
        &view,
        cx,
        format!("one\r\ntwo\r\nOpened \x1b]8;;{target}\x1b\\PR #12\x1b]8;;\x1b\\ for review\r\n")
            .as_bytes(),
    );
    let line = line_of(&view, cx, pane, "Opened PR #12");
    let on_link = cell_point(&view, cx, pane, line, 9);

    move_to(cx, on_link, cmd());
    assert_eq!(
        hovered(&view, cx, pane),
        Some(vec![LinkSegment {
            line,
            start_col: 7,
            end_col: 13
        }])
    );
    let off_link = cell_point(&view, cx, pane, line, 16);
    move_to(cx, off_link, cmd());
    assert!(
        hovered(&view, cx, pane).is_none(),
        "plain words are not links"
    );

    cmd_click(cx, on_link);
    assert_eq!(
        view.read_with(cx, |v, _| v.opened_links.borrow().clone()),
        vec![target.to_owned()]
    );

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn cmd_click_below_the_last_line_does_not_open_anything(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);
    let pane = feed_pane(&view, cx, b"https://example.com/last");
    let rows = view.read_with(cx, |v, _| v.panes[&pane].grid.rendered_line_count());
    let below = cell_point(&view, cx, pane, rows + 2, 3);
    cmd_click(cx, below);
    assert!(view.read_with(cx, |v, _| v.opened_links.borrow().is_empty()));

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[test]
fn underline_rects_follow_scroll_and_skip_rows_out_of_view() {
    let segments = [
        LinkSegment {
            line: 0,
            start_col: 2,
            end_col: 6,
        },
        LinkSegment {
            line: 3,
            start_col: 0,
            end_col: 4,
        },
    ];
    let rects = underline_rects(&segments, -34.0, 100.0, 17.0, 8.0);
    assert_eq!(
        rects,
        vec![UnderlineRect {
            left: crate::terminal::TERMINAL_PADDING_PX,
            top: crate::terminal::TERMINAL_PADDING_PX + 4.0 * 17.0 - 34.0 - 2.0,
            width: 32.0,
        }]
    );
}

#[test]
fn open_outcome_reports_spawn_and_exit_failures() {
    let ok = std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    assert_eq!(open_outcome(Ok(ok)), Ok(()));
    let failed = std::process::Output {
        status: std::process::ExitStatus::from_raw(1 << 8),
        stdout: Vec::new(),
        stderr: b"The file /nope does not exist.\n".to_vec(),
    };
    assert_eq!(
        open_outcome(Ok(failed)),
        Err("The file /nope does not exist.".to_owned())
    );
    let spawn = std::io::Error::new(std::io::ErrorKind::NotFound, "no open");
    assert_eq!(open_outcome(Err(spawn)), Err("no open".to_owned()));
}

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::{HIT_TARGETS, WellsAppView};
use crate::tool_tab::ToolKind;

fn open<'a>(
    cx: &'a mut TestAppContext,
    sandbox: &TestSandbox,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let layout_path = Some(sandbox.root_dir().join("layout.json"));
    let dir = sandbox.root_dir().join("layouts");
    let (view, vcx) = cx.add_window_view(|window, cx| {
        let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
        view.enable_layout_profiles(Some(dir), cx);
        view
    });
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1400.0), px(900.0)));
    settle(vcx);
    (view, vcx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        draw(cx);
        cx.run_until_parked();
    }
    draw(cx);
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), gpui::Modifiers::none());
    settle(cx);
}

fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
    cx.simulate_keystrokes(keystrokes);
    settle(cx);
}

fn popup(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<ToolKind> {
    view.read_with(cx, |v, _| v.tools.popup)
}

fn tab_tools(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<Option<ToolKind>> {
    view.read_with(cx, |v, _| {
        v.state.layout.tabs().iter().map(|t| t.tool).collect()
    })
}

#[gpui::test]
fn quick_go_to_lists_every_tool_and_opens_one_as_a_popup(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    keys(cx, "cmd-p");
    for kind in ToolKind::ALL {
        let id = format!("palette-tool-{}", kind.slug());
        assert!(bounds(&id).is_some(), "{id} listed in Quick Go To");
    }
    keys(cx, "j i r a");
    assert!(bounds("palette-tool-jira").is_some());
    assert!(bounds("palette-tool-git").is_none(), "query filters tools");
    keys(cx, "escape");
    keys(cx, "cmd-p");
    click(cx, "palette-tool-inbox");
    assert_eq!(popup(&view, cx), Some(ToolKind::Inbox));
    assert!(bounds("tool-popup").is_some() && bounds("tool-popup-pin").is_some());
    assert!(
        bounds("inbox-empty").is_some(),
        "inbox body inside the popup"
    );
    keys(cx, "escape");
    assert_eq!(popup(&view, cx), None);
    assert!(bounds("tool-popup").is_none());
}

#[gpui::test]
fn typing_in_a_tool_popup_never_reaches_the_terminal(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    view.update(cx, |v, cx| v.open_tool(ToolKind::Inbox, cx));
    settle(cx);
    let before = view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().len());
    keys(cx, "l s enter");
    let after = view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().len());
    assert_eq!(before, after);
    assert_eq!(popup(&view, cx), Some(ToolKind::Inbox));
}

#[gpui::test]
fn pinning_turns_the_popup_into_a_tab_that_can_be_revisited_and_closed(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    keys(cx, "cmd-shift-g");
    assert_eq!(popup(&view, cx), Some(ToolKind::Git), "⌘⇧G opens the popup");
    assert!(bounds("tool-popup").is_some() && bounds("git-view").is_some());
    click(cx, "tool-popup-pin");
    assert_eq!(popup(&view, cx), None);
    assert_eq!(tab_tools(&view, cx), vec![None, Some(ToolKind::Git)]);
    assert!(bounds("tool-tab-git").is_some(), "tab strip shows the tool");
    assert!(bounds("tool-tab-view-git").is_some() && bounds("git-view").is_some());
    assert!(view.read_with(cx, |v, _| v.git_view_open()));

    click(cx, "ws-tab-idx-0");
    assert!(bounds("tool-tab-view-git").is_none());
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));
    keys(cx, "cmd-shift-g");
    assert_eq!(popup(&view, cx), None, "a pinned tool reopens its tab");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        1
    );
    click(cx, "ws-tab-idx-0");
    click(cx, "ws-tab-idx-1");
    assert!(bounds("tool-tab-view-git").is_some());

    click(cx, "ws-tab-close-1");
    assert_eq!(tab_tools(&view, cx), vec![None]);
    assert!(bounds("tool-tab-git").is_none());
}

#[gpui::test]
fn unpin_returns_the_tool_to_a_popup(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    view.update(cx, |v, cx| v.open_tool(ToolKind::Inbox, cx));
    settle(cx);
    click(cx, "tool-popup-pin");
    assert_eq!(tab_tools(&view, cx), vec![None, Some(ToolKind::Inbox)]);
    click(cx, "tool-tab-unpin");
    assert_eq!(tab_tools(&view, cx), vec![None]);
    assert_eq!(popup(&view, cx), Some(ToolKind::Inbox));
    click(cx, "tool-popup-close");
    assert_eq!(popup(&view, cx), None);
}

#[gpui::test]
fn jira_and_dev_tools_shortcuts_open_popups_and_flags_follow_them(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    keys(cx, "cmd-shift-k");
    assert_eq!(popup(&view, cx), Some(ToolKind::DevTools));
    assert!(view.read_with(cx, |v, _| v.panels.devtools.open));
    assert!(bounds("devtools-page").is_some() || bounds("tool-popup").is_some());
    keys(cx, "cmd-y");
    assert_eq!(popup(&view, cx), Some(ToolKind::History));
    let flags = view.read_with(cx, |v, _| (v.panels.devtools.open, v.state.history.open));
    assert_eq!(flags, (false, true), "only the shown tool keeps its flag");
    keys(cx, "escape");
    assert_eq!(popup(&view, cx), None);
    assert!(view.read_with(cx, |v, _| !v.state.history.open));
}

#[gpui::test]
fn a_legacy_open_is_promoted_into_the_popup_or_the_pinned_tab(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    view.update(cx, |v, _| v.open_devtools(None));
    settle(cx);
    assert_eq!(popup(&view, cx), Some(ToolKind::DevTools));
    click(cx, "tool-popup-pin");
    assert_eq!(tab_tools(&view, cx), vec![None, Some(ToolKind::DevTools)]);
    click(cx, "ws-tab-idx-0");
    assert!(view.read_with(cx, |v, _| !v.panels.devtools.open));
    view.update(cx, |v, _| v.open_devtools(None));
    settle(cx);
    assert_eq!(popup(&view, cx), None);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tool()),
        Some(ToolKind::DevTools)
    );
    assert!(view.read_with(cx, |v, _| v.panels.devtools.open));
}

#[gpui::test]
fn closing_the_only_tab_when_it_holds_a_tool_keeps_the_window(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    view.update(cx, |v, cx| v.open_tool(ToolKind::Inbox, cx));
    settle(cx);
    click(cx, "tool-popup-pin");
    click(cx, "ws-tab-close-0");
    assert_eq!(tab_tools(&view, cx), vec![Some(ToolKind::Inbox)]);
    click(cx, "ws-tab-close-0");
    assert_eq!(
        tab_tools(&view, cx),
        vec![None],
        "demoted to a terminal tab"
    );
}

#[gpui::test]
fn the_git_changes_dock_panel_is_retired(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    let err = view.update(cx, |v, _| v.focus_panel("git"));
    assert!(err.is_err(), "git is no longer a panel");
    assert!(bounds("dock-panel-git").is_none());
}

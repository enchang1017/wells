use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualContext, VisualTestContext, px, size};
use serde_json::Value;
use wells_core::desktop_control::DesktopControlHub;
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::{
    DesktopCall, DesktopCaptureParams, DesktopCaptureResult, DesktopDiagnosticsResult,
    DesktopRunActionParams, DesktopRunActionResult, DesktopSelection, desktop_error_code,
};
use wells_test_harness::TestSandbox;

use super::WellsAppView;

fn open_view<'a>(
    cx: &'a mut TestAppContext,
    sandbox: &TestSandbox,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let (view, vcx) =
        cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
    draw(vcx);
    (view, vcx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn call(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    call: DesktopCall,
) -> Result<Value, wells_protocol::JsonRpcError> {
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    draw(cx);
    reply
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    action_id: &str,
    params: &[(&str, &str)],
) -> Result<DesktopRunActionResult, wells_protocol::JsonRpcError> {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    call(
        view,
        cx,
        DesktopCall::RunAction(DesktopRunActionParams {
            window: None,
            action_id: action_id.to_owned(),
            params,
        }),
    )
    .map(|value| serde_json::from_value(value).expect("run result"))
}

fn selection(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> DesktopSelection {
    serde_json::from_value(call(view, cx, DesktopCall::State).expect("state")).expect("selection")
}

#[gpui::test]
fn desktop_state_reports_selection_and_open_overlays(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let state = selection(&view, cx);
    assert_eq!(state.surface, "terminal");
    assert_eq!((state.tab.index, state.tab.count), (0, 1));
    assert_eq!(state.pane_count, 1);
    assert!(state.overlays.is_empty());
    assert!(!state.daemon_connected);

    view.update(cx, |v, _| v.open_settings());
    let state = selection(&view, cx);
    assert_eq!(state.overlays, vec!["settings".to_owned()]);
}

#[gpui::test]
fn desktop_run_action_dispatches_and_maps_failures(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let result = run(&view, cx, "pane.split_right", &[]).expect("split");
    assert_eq!(result.selection.pane_count, 2);

    let err = run(&view, cx, "pane.explode", &[]).expect_err("unknown");
    assert_eq!(err.code, desktop_error_code::UNKNOWN_ACTION);
    let err = run(&view, cx, "tab.select_3", &[]).expect_err("missing tab");
    assert_eq!(err.code, desktop_error_code::ACTION_UNAVAILABLE);
    let err = run(&view, cx, "space.new", &[]).expect_err("missing name");
    assert_eq!(err.code, desktop_error_code::INVALID_ACTION_PARAMS);
    let err = run(&view, cx, "terminal.clear", &[]).expect_err("no session");
    assert_eq!(err.code, desktop_error_code::ACTION_UNAVAILABLE);

    view.update(cx, |v, _| v.open_settings());
    let err = run(&view, cx, "pane.split_down", &[]).expect_err("blocked by settings");
    assert_eq!(err.code, desktop_error_code::ACTION_UNAVAILABLE);
    assert!(err.message.contains("Settings"), "{}", err.message);
    assert_eq!(selection(&view, cx).pane_count, 2);
}

#[gpui::test]
fn desktop_run_action_applies_parameters(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let result = run(&view, cx, "tab.rename", &[("title", "Build")]).expect("rename");
    assert_eq!(result.selection.tab.title, "Build");
    assert!(result.selection.overlays.is_empty());

    let result = run(&view, cx, "space.new", &[("name", "api")]).expect("space");
    assert_eq!(result.selection.space.name, "api");
    assert_eq!(result.selection.space.count, 2);
    assert!(result.status_banner.is_some_and(|b| b.contains("api")));

    let result = run(&view, cx, "terminal.find", &[("query", "needle")]).expect("find");
    assert!(
        result
            .selection
            .overlays
            .contains(&"terminal_search".to_owned())
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.query.clone()),
        "needle"
    );

    let result = run(&view, cx, "tab.new", &[]).expect("new tab");
    assert_eq!(result.selection.tab.count, 2);
    let result = run(&view, cx, "tab.select_1", &[("index", "1")]).expect("select");
    assert_eq!(result.selection.tab.index, 0);
}

#[gpui::test]
fn desktop_capture_lists_redaction_regions_only_when_requested(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let capture = |cx: &mut VisualTestContext, redact: bool| -> DesktopCaptureResult {
        let params = DesktopCaptureParams {
            window: None,
            redact,
        };
        serde_json::from_value(call(&view, cx, DesktopCall::Capture(params)).expect("capture"))
            .expect("capture result")
    };
    let plain = capture(cx, false);
    assert!(plain.redact_regions.is_empty());
    assert_eq!(plain.native_window_number, None);
    assert!(plain.bounds.width >= 1280.0 - 1.0);

    let redacted = capture(cx, true);
    let content = redacted
        .redact_regions
        .iter()
        .find(|r| r.kind == "content")
        .expect("content region");
    assert!(content.rect.width > 100.0 && content.rect.height > 100.0);

    view.update(cx, |v, _| v.toggle_history_drawer());
    draw(cx);
    let redacted = capture(cx, true);
    assert!(redacted.redact_regions.iter().any(|r| r.kind == "history"));
}

#[gpui::test]
fn desktop_diagnostics_reports_daemon_state_and_recent_errors(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    view.update(cx, |v, _| {
        v.state.status_banner = Some("Spawn failed: no such command".to_owned());
        v.observe_diagnostics();
        v.state.status_banner = Some("Created space api".to_owned());
        v.observe_diagnostics();
    });
    let result: DesktopDiagnosticsResult =
        serde_json::from_value(call(&view, cx, DesktopCall::Diagnostics).expect("diag"))
            .expect("diagnostics");
    assert!(!result.daemon_connected);
    assert!(
        result
            .current
            .iter()
            .any(|d| d.source == "daemon" && d.severity == "error")
    );
    let severities: Vec<&str> = result.recent.iter().map(|d| d.severity.as_str()).collect();
    assert_eq!(severities, vec!["error", "info"]);
}

#[gpui::test]
fn desktop_hub_requests_are_answered_on_the_ui_thread(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let hub = DesktopControlHub::default();
    view.update_in(cx, |v, window, cx| {
        v.attach_desktop_control(&hub, window, cx)
    });
    let ids = hub.window_ids();
    assert_eq!(ids.len(), 1);

    let worker_hub = hub.clone();
    let id = ids[0];
    let worker = std::thread::spawn(move || {
        worker_hub.call_window(id, DesktopCall::State, Duration::from_secs(10))
    });
    while !worker.is_finished() {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
    let state = worker.join().expect("join").expect("state reply");
    assert_eq!(state["window"], id);
    assert_eq!(state["surface"], "terminal");
}

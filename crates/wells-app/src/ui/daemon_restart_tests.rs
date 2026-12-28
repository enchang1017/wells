use std::time::{Duration, Instant};

use gpui::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::{HIT_TARGETS, WellsAppView};
use crate::daemon_restart::{
    DaemonRestartEvent, RestartCandidate, RestartReport, RestartStage, Restored,
};

const WARNING: &str = "Daemon is a different build (0.4.2) than this app (0.4.4).";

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
    let (view, vcx) =
        cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
    view.update(vcx, |v, _| {
        v.state.daemon_version_warning = Some(WARNING.to_owned())
    });
    draw(vcx);
    (view, vcx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
}

fn wait_for(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    what: &str,
    check: impl Fn(&WellsAppView) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let done = view.update(cx, |v, cx| {
            if v.drain_backend_events() {
                cx.notify();
            }
            check(v)
        });
        draw(cx);
        if done {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::park_timeout(Duration::from_millis(15));
    }
}

fn candidate(id: &str, label: &str, note_agent: bool) -> RestartCandidate {
    RestartCandidate {
        session_id: id.to_owned(),
        label: label.to_owned(),
        agent: note_agent.then_some(wells_protocol::AgentKind::Claude),
        resumes: note_agent,
        preserved: false,
        last_cwd: "/repo".to_owned(),
    }
}

fn show_confirm(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    rows: Vec<RestartCandidate>,
) {
    view.update(cx, |v, cx| {
        v.daemon_restart.begin();
        v.apply_daemon_restart_event(DaemonRestartEvent::Candidates(Ok(rows)));
        cx.notify();
    });
    draw(cx);
}

#[gpui::test]
fn banner_button_reports_a_disconnected_daemon_without_restarting(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    assert!(bounds("daemon-restart-button").is_some());
    click(cx, "daemon-restart-button");
    wait_for(&view, cx, "offline failure", |v| {
        v.daemon_restart.result.is_some()
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.daemon_restart.stage, RestartStage::Idle);
        assert!(
            v.daemon_restart
                .result
                .as_deref()
                .is_some_and(|t| t.contains("disconnected"))
        );
    });
    assert!(cx.debug_bounds("daemon-restart-result").is_some());
    click(cx, "daemon-restart-dismiss");
    assert!(cx.debug_bounds("daemon-restart-result").is_none());
}

#[gpui::test]
fn no_button_without_a_local_warning(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    view.update(cx, |v, _| v.state.daemon_version_warning = None);
    draw(cx);
    assert!(cx.debug_bounds("daemon-restart-button").is_none());
}

#[gpui::test]
fn confirmation_lists_sessions_toggles_and_cancels(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    show_confirm(
        &view,
        cx,
        vec![candidate("a", "lead", true), candidate("b", "shell", false)],
    );
    assert!(cx.debug_bounds("daemon-restart-modal").is_some());
    assert!(bounds("daemon-restart-row-0").is_some() && bounds("daemon-restart-row-1").is_some());
    click(cx, "daemon-restart-row-1");
    view.read_with(cx, |v, _| {
        let selection = v.daemon_restart.selection().expect("still confirming");
        assert!(selection.is_checked("a"));
        assert!(!selection.is_checked("b"));
    });
    click(cx, "daemon-restart-cancel");
    view.read_with(cx, |v, _| {
        assert_eq!(v.daemon_restart.stage, RestartStage::Idle)
    });
    assert!(cx.debug_bounds("daemon-restart-modal").is_none());
}

#[gpui::test]
fn confirming_disables_the_button_and_sends_the_restart(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    show_confirm(&view, cx, Vec::new());
    click(cx, "daemon-restart-confirm");
    view.read_with(cx, |v, _| assert!(v.daemon_restart.busy()));
    wait_for(&view, cx, "offline run failure", |v| {
        !v.daemon_restart.busy()
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.daemon_restart
                .result
                .as_deref()
                .is_some_and(|t| t.contains("disconnected"))
        );
    });
}

#[gpui::test]
fn finished_restart_rebinds_the_pane_and_shows_the_summary(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(cx, &sandbox);
    let pane = view.update(cx, |v, _| {
        let pane = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(pane, Some("old-id".into()));
        v.daemon_restart.begin();
        v.apply_daemon_restart_event(DaemonRestartEvent::Candidates(Ok(Vec::new())));
        v.daemon_restart.confirm();
        pane
    });
    let report = RestartReport {
        restored: vec![Restored {
            label: "lead".into(),
            old_id: "old-id".into(),
            new_id: "new-id".into(),
        }],
        ..RestartReport::default()
    };
    view.update(cx, |v, cx| {
        v.apply_daemon_restart_event(DaemonRestartEvent::Finished(report));
        cx.notify();
    });
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.layout.session_for_pane(pane), Some("new-id"));
        assert_eq!(
            v.daemon_restart.result.as_deref(),
            Some("Daemon restarted: 1 session restored.")
        );
    });
    assert!(cx.debug_bounds("daemon-restart-result").is_some());
}

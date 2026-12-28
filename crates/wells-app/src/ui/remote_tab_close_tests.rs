use std::path::PathBuf;

use gpui::{Entity, Modifiers, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::{DaemonEvent, ProcessState, SessionId, SessionInfo};
use wells_test_harness::TestSandbox;

use super::WellsAppView;
use crate::backend::BackendEvent;
use crate::layout::{PaneId, WorkspaceLayout};
use crate::remote::sessions::tests::session;
use crate::remote::{LinkStatus, SessionKey};

const LIVE: &str = "aaaa0001";
const EXITED: &str = "bbbb0002";
const AGENT: &str = "cccc0003";

fn open_view<'a>(
    cx: &'a mut TestAppContext,
    sandbox: &TestSandbox,
    layout_path: Option<PathBuf>,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let (view, vcx) = cx.add_window_view(|window, cx| {
        WellsAppView::new_for_ui_test(paths, layout_path, window, cx)
    });
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
    (view, vcx)
}

fn exited(id: &str) -> SessionInfo {
    SessionInfo {
        process: ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 5,
        },
        ..session(id, id, "t9")
    }
}

fn remote_sessions() -> Vec<SessionInfo> {
    vec![
        session(LIVE, LIVE, "t10"),
        exited(EXITED),
        session(AGENT, AGENT, "t8"),
    ]
}

fn mount_remote_tabs(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> [PaneId; 3] {
    view.update(cx, |v, cx| {
        let local = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(local, Some(EXITED.to_owned()));
        v.state.apply_sessions(vec![session(EXITED, "twin", "t1")]);
        v.state.live_panes.insert(local, EXITED.to_owned());
        let (_, first) = v
            .state
            .layout
            .create_space(String::new(), Some("gpu".to_owned()), None);
        let second = v.state.layout.new_tab(None).1;
        let third = v.state.layout.new_tab(None).1;
        v.remote.set_status_for_test("gpu", LinkStatus::Connected);
        v.handle_remote_event("gpu", BackendEvent::SessionsReplaced(remote_sessions()));
        for (pane, id) in [(first, LIVE), (second, EXITED), (third, AGENT)] {
            v.panes.entry(pane).or_default();
            v.state
                .layout
                .assign_session_to_pane(pane, Some(id.to_owned()));
            v.state.live_panes.insert(pane, id.to_owned());
        }
        v.state.status_banner = None;
        cx.notify();
        [first, second, third]
    })
}

fn draw(cx: &mut VisualTestContext) {
    super::HIT_TARGETS.with(|targets| targets.borrow_mut().clear());
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn on_screen(cx: &mut VisualTestContext, selector: &str) -> bool {
    draw(cx);
    super::HIT_TARGETS.with(|targets| targets.borrow().contains_key(selector))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let bounds = super::HIT_TARGETS
        .with(|targets| targets.borrow().get(selector).copied())
        .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
}

fn bound(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, id: &str) -> bool {
    view.read_with(cx, |v, _| {
        v.state
            .layout
            .find_pane_by_key(&SessionKey::remote("gpu", id))
            .is_some()
    })
}

fn row(id: &str) -> String {
    format!("remote-session-gpu:{id}")
}

fn attach_missing(pane_id: PaneId, target: &str) -> BackendEvent {
    BackendEvent::AttachFailed {
        pane_id,
        target: target.to_owned(),
        message: format!("Attach failed: JSON-RPC error (-32001): session not found: {target}"),
        session_missing: true,
    }
}

fn removed(id: &str) -> BackendEvent {
    BackendEvent::DaemonEvent(Box::new(DaemonEvent::SessionRemoved {
        session_id: SessionId::new(id),
        name: None,
        timestamp_ms: 9,
    }))
}

#[gpui::test]
fn closing_an_exited_remote_tab_removes_its_sidebar_row_for_good(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    mount_remote_tabs(&view, cx);
    assert!(on_screen(cx, &row(EXITED)));

    click(cx, "ws-tab-close-1");

    assert!(!bound(&view, cx, EXITED));
    assert!(bound(&view, cx, LIVE) && bound(&view, cx, AGENT));
    assert!(!on_screen(cx, &row(EXITED)), "exited row must be dismissed");
    view.update(cx, |v, cx| {
        v.state.apply_sessions(vec![session(EXITED, "twin", "t1")]);
        v.handle_remote_event("gpu", BackendEvent::SessionsReplaced(remote_sessions()));
        cx.notify();
    });
    assert!(!on_screen(cx, &row(EXITED)), "snapshots must not revive it");
    assert!(on_screen(cx, &row(LIVE)) && on_screen(cx, &row(AGENT)));
    view.read_with(cx, |v, _| {
        assert!(v.sent_remote_kills.borrow().is_empty());
        assert!(v.sent_kill_targets.borrow().is_empty());
    });
}

#[gpui::test]
fn closing_a_remote_tab_never_dismisses_the_local_twin(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        let local = v
            .state
            .layout
            .find_pane_by_key(&SessionKey::local(EXITED))
            .expect("local twin");
        v.state.layout.assign_session_to_pane(local, None);
    });

    click(cx, "ws-tab-close-1");

    view.read_with(cx, |v, _| {
        assert!(!v.state.layout.is_sidebar_session_dismissed(EXITED));
    });
}

#[gpui::test]
fn closing_a_live_remote_tab_kills_only_that_remote_session(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    mount_remote_tabs(&view, cx);

    click(cx, "ws-tab-close-0");

    assert!(!bound(&view, cx, LIVE));
    assert!(bound(&view, cx, EXITED) && bound(&view, cx, AGENT));
    view.read_with(cx, |v, _| {
        assert_eq!(
            *v.sent_remote_kills.borrow(),
            vec![SessionKey::remote("gpu", LIVE)]
        );
        assert!(v.sent_kill_targets.borrow().is_empty());
    });
    assert!(
        on_screen(cx, &row(LIVE)),
        "a session stays listed until its daemon reports the exit"
    );
}

#[gpui::test]
fn closing_the_sole_exited_remote_pane_keeps_an_empty_tab(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    let [first, second, third] = mount_remote_tabs(&view, cx);
    view.update_in(cx, |v, window, cx| {
        v.close_pane_by_id(first, window);
        v.close_pane_by_id(third, window);
        v.close_pane_by_id(second, window);
        cx.notify();
        assert_eq!(v.state.layout.tabs().len(), 1);
        assert_eq!(v.state.layout.session_for_pane(second), None);
    });
    assert!(!on_screen(cx, &row(EXITED)));
}

#[gpui::test]
fn reopening_a_dismissed_remote_session_lists_it_again(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    mount_remote_tabs(&view, cx);
    click(cx, "ws-tab-close-1");
    view.update(cx, |v, cx| {
        v.open_remote_session(SessionKey::remote("gpu", EXITED));
        cx.notify();
    });
    assert!(bound(&view, cx, EXITED));
    assert!(on_screen(cx, &row(EXITED)));
}

#[gpui::test]
fn attach_failure_arriving_after_removal_is_ignored(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    let [_, second, _] = mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        v.handle_remote_event("gpu", removed(EXITED));
        assert!(!v.state.layout.contains_pane(second));
        v.state.status_banner = None;
        v.handle_remote_event("gpu", attach_missing(second, EXITED));
        assert_eq!(v.state.status_banner, None);
    });
}

#[gpui::test]
fn attach_failure_for_a_missing_session_closes_only_its_tab(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    let [_, second, _] = mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        v.state.live_panes.remove(&second);
        v.pane_runtime_mut(second).pending_attach = Some(EXITED.to_owned());
        v.handle_remote_event("gpu", attach_missing(second, EXITED));
        assert!(!v.state.layout.contains_pane(second));
        assert!(
            !v.state
                .status_banner
                .as_deref()
                .is_some_and(|banner| banner.contains("not found"))
        );
        assert!(
            v.state
                .layout
                .find_pane_by_key(&SessionKey::local(EXITED))
                .is_some()
        );
        assert!(v.sent_remote_kills.borrow().is_empty());
    });
    assert!(bound(&view, cx, LIVE) && bound(&view, cx, AGENT));
}

#[gpui::test]
fn attach_failure_for_a_missing_session_keeps_a_pinned_tab(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    let [_, second, _] = mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        let space = v.state.layout.active_space;
        v.state.layout.spaces[space].tabs[1].pinned = true;
        v.state.live_panes.remove(&second);
        v.handle_remote_event("gpu", attach_missing(second, EXITED));
        assert!(v.state.layout.contains_pane(second));
        assert_eq!(v.state.layout.session_for_pane(second), None);
    });
}

#[gpui::test]
fn transient_attach_failure_keeps_the_binding(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox, None);
    let [first, _, _] = mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        v.state.live_panes.remove(&first);
        v.handle_remote_event(
            "gpu",
            BackendEvent::AttachFailed {
                pane_id: first,
                target: LIVE.to_owned(),
                message: "Attach stream failed".to_owned(),
                session_missing: false,
            },
        );
        assert_eq!(v.state.layout.session_for_pane(first), Some(LIVE));
        assert_eq!(
            v.state.status_banner.as_deref(),
            Some("gpu: Attach stream failed")
        );
    });
}

#[gpui::test]
fn bindings_cleared_by_a_remote_snapshot_are_saved(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let layout_path = sandbox.root_dir().join("layout.json");
    let (view, cx) = open_view(cx, &sandbox, Some(layout_path.clone()));
    let [first, second, third] = mount_remote_tabs(&view, cx);
    view.update(cx, |v, _| {
        v.save_layout();
        let present = remote_sessions()
            .into_iter()
            .filter(|s| s.id.as_str() != EXITED)
            .collect();
        v.handle_remote_event("gpu", BackendEvent::SessionsReplaced(present));
    });
    let saved = WorkspaceLayout::load_from_path(&layout_path).layout;
    assert_eq!(saved.session_for_pane(first), Some(LIVE));
    assert_eq!(saved.session_for_pane(second), None);
    assert_eq!(saved.session_for_pane(third), Some(AGENT));
}

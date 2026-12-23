use gpui::{Entity, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::DesktopCall;
use wells_test_harness::TestSandbox;

use super::WellsAppView;
use crate::backend::BackendEvent;
use crate::layout::PaneId;
use crate::remote::sessions::tests::session;
use crate::remote::{LinkStatus, MachineScope, SessionKey};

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
    (view, vcx)
}

fn twin_panes(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> (PaneId, PaneId) {
    view.update(cx, |v, _| {
        let local = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(local, Some("same0001".to_owned()));
        v.state
            .apply_sessions(vec![session("same0001", "worker", "t1")]);
        let (_, remote) = v
            .state
            .layout
            .create_space(String::new(), Some("gpu".to_owned()), None);
        v.panes.entry(remote).or_default();
        v.remote.set_status_for_test("gpu", LinkStatus::Connected);
        v.handle_remote_event(
            "gpu",
            BackendEvent::SessionsReplaced(vec![session("same0001", "worker", "t1")]),
        );
        v.state
            .layout
            .assign_session_to_pane(remote, Some("same0001".to_owned()));
        v.state.live_panes.insert(local, "same0001".to_owned());
        v.state.live_panes.insert(remote, "same0001".to_owned());
        (local, remote)
    })
}

#[gpui::test]
fn remote_link_loss_detaches_only_remote_panes_and_drops_input(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let (local, remote) = twin_panes(&view, cx);

    view.update(cx, |v, _| {
        v.remote
            .set_status_for_test("gpu", LinkStatus::Connected.on_connection_lost());
        v.handle_remote_event("gpu", BackendEvent::Connected(false));
        assert!(v.state.live_panes.contains_key(&local));
        assert!(!v.state.live_panes.contains_key(&remote));
        assert_eq!(v.state.layout.session_for_pane(remote), Some("same0001"));

        v.send_raw_input(remote, b"rm -rf build\r".to_vec());
        let notice = v.input_notice_for(remote).expect("dropped input notice");
        assert!(notice.message.contains("gpu is disconnected"));
        assert!(notice.message.contains("never replayed"));
        assert!(
            v.state
                .status_banner
                .as_deref()
                .is_some_and(|b| b.contains("gpu is disconnected"))
        );
    });
}

#[gpui::test]
fn local_removal_of_same_id_keeps_remote_pane(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let (local, remote) = twin_panes(&view, cx);
    view.update(cx, |v, _| {
        v.state.apply_sessions(Vec::new());
        assert_eq!(v.state.layout.session_for_pane(local), None);
        assert_eq!(
            v.state
                .session_for_pane_scoped(remote)
                .map(|s| s.cwd.as_str()),
            Some("/srv/app")
        );
        assert!(v.state.live_panes.contains_key(&remote));
    });
}

#[gpui::test]
fn remote_pane_events_from_the_local_daemon_are_ignored(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let (local, remote) = twin_panes(&view, cx);
    view.read_with(cx, |v, _| {
        let output = |pane_id| BackendEvent::PaneDetached {
            pane_id,
            session_id: wells_protocol::SessionId::new("same0001"),
        };
        assert!(!v.pane_event_in_scope(&MachineScope::Local, &output(remote)));
        assert!(v.pane_event_in_scope(&MachineScope::Local, &output(local)));
        assert!(v.pane_event_in_scope(&MachineScope::remote("gpu"), &output(remote)));
        assert!(!v.pane_event_in_scope(&MachineScope::remote("gpu"), &output(local)));
    });
}

#[gpui::test]
fn closing_a_remote_pane_never_kills_the_local_twin(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let (_, remote) = twin_panes(&view, cx);
    view.update(cx, |v, _| {
        v.kill_unreferenced_keys(vec![SessionKey::remote("gpu", "same0001")]);
        assert!(v.sent_kill_targets.borrow().is_empty());
        v.state.layout.assign_session_to_pane(remote, None);
        v.kill_unreferenced_keys(vec![SessionKey::local("same0001")]);
        assert!(v.sent_kill_targets.borrow().is_empty());
    });
}

#[gpui::test]
fn desktop_state_reports_remote_space_and_link(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let (_, remote) = twin_panes(&view, cx);
    view.update(cx, |v, _| {
        v.state.layout.focus_pane(remote);
        v.remote.set_status_for_test(
            "gpu",
            LinkStatus::default()
                .on_failure("tunnel down")
                .on_failure("still down"),
        );
    });
    let value = view
        .update_in(cx, |v, window, cx| {
            v.answer_desktop_call(&DesktopCall::State, window, cx)
        })
        .expect("state");
    let state: wells_protocol::desktop::DesktopSelection =
        serde_json::from_value(value).expect("selection");
    assert_eq!(state.space.machine.as_deref(), Some("gpu"));
    let session = state.session.expect("session");
    assert_eq!(session.machine.as_deref(), Some("gpu"));
    assert_eq!(state.machines.len(), 1);
    assert_eq!(state.machines[0].state, "disconnected");
    assert_eq!(state.machines[0].last_error.as_deref(), Some("still down"));
}

#[gpui::test]
fn unknown_machine_space_is_rejected_by_the_space_dialog(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    view.update(cx, |v, cx| {
        v.open_create_space_modal(cx);
        v.space_modal.machine = "ghost".to_owned();
        v.space_modal.default_cwd = "/srv/app".to_owned();
        v.submit_space_modal();
        let error = v.space_modal.error.clone().expect("modal error");
        assert!(error.contains("Unknown machine `ghost`"), "{error}");
        assert_eq!(v.state.layout.spaces.len(), 1);
    });
}

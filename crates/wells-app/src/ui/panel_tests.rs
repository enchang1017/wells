use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::{
    DesktopCall, DesktopRunActionParams, DesktopRunActionResult, DesktopSelection,
    desktop_error_code,
};
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta,
};
use wells_test_harness::TestSandbox;

use super::{HIT_TARGETS, WellsAppView};
use crate::attention::{AttentionAlert, UnreadReason, watermark_for_session};
use crate::layout::PaneId;

struct Fixture {
    sandbox: TestSandbox,
}

impl Fixture {
    fn new() -> Self {
        Self {
            sandbox: TestSandbox::new().expect("sandbox"),
        }
    }

    fn inbox_path(&self) -> PathBuf {
        self.sandbox.state_dir().join("inbox.json")
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let paths = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let layout_path = Some(self.sandbox.root_dir().join("layout.json"));
        let dir = self.sandbox.root_dir().join("layouts");
        let inbox = self.inbox_path();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.enable_layout_profiles(Some(dir), cx);
            view.enable_inbox(inbox);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1400.0), px(900.0)));
        draw(vcx);
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn top(selector: &str) -> f32 {
    bounds(selector)
        .unwrap_or_else(|| panic!("`{selector}` is not rendered"))
        .origin
        .y
        .as_f32()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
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
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: action_id.to_owned(),
        params,
    });
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    draw(cx);
    reply.map(|value| serde_json::from_value(value).expect("run result"))
}

fn selection(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> DesktopSelection {
    let value = view
        .update_in(cx, |v, window, cx| {
            v.answer_desktop_call(&DesktopCall::State, window, cx)
        })
        .expect("state");
    serde_json::from_value(value).expect("selection")
}

fn session(id: &str, name: &str, state: AgentState) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(name.to_owned()),
        labels: BTreeMap::new(),
        command: vec!["/bin/sh".to_owned()],
        cwd: "/tmp".to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1_000,
        process: ProcessState::Running { pid: 1 },
        status: AgentStatus {
            state,
            updated_at_ms: 2_000,
            ..AgentStatus::default()
        },
        meta: SessionMeta::default(),
    }
}

fn alert(info: &SessionInfo, reason: UnreadReason) -> AttentionAlert {
    AttentionAlert {
        session_id: info.id.as_str().to_owned(),
        session_name: info.name.clone().unwrap_or_default(),
        state: info.status.state,
        reason,
        body: "Approve the migration?".to_owned(),
        watermark: watermark_for_session(info),
    }
}

#[gpui::test]
fn review_layout_stacks_builtin_and_new_panels_in_dock_order(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    assert!(
        bounds("dock-panel-inbox").is_none(),
        "Default has no F49 panels"
    );
    run(&view, cx, "layout.switch", &[("name", "Review")]).expect("review");
    let (inspector, inbox) = (top("inspector-panel"), top("dock-panel-inbox"));
    assert!(inspector < inbox, "{inspector} {inbox}");
    assert!(bounds("dock-panel-git").is_none(), "Git Changes is retired");
    assert!(bounds("dock-right").is_some());
    assert!(top("quick-reply-input") < top("dock-panel-output"));
    assert!(bounds("output-empty").is_some());

    run(&view, cx, "layout.toggle_panel", &[("panel", "spaces")]).expect("spaces");
    assert!(top("workspace-titlebar") < top("dock-panel-spaces"));
    assert!(bounds("space-node-0").is_some());

    let before = bounds("dock-panel-inbox")
        .expect("inbox")
        .size
        .height
        .as_f32();
    click(cx, "panel-collapse-inbox");
    let after = bounds("dock-panel-inbox")
        .expect("inbox")
        .size
        .height
        .as_f32();
    assert!(after < before && after < 40.0, "{before} → {after}");
    click(cx, "panel-collapse-inbox");
    assert!(
        bounds("dock-panel-inbox")
            .expect("inbox")
            .size
            .height
            .as_f32()
            > 40.0
    );
}

#[gpui::test]
fn space_tree_clicks_select_spaces_tabs_and_panes(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let (first_pane, second_pane) = view.update(cx, |v, _| {
        let first = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(first, Some("s1".into()));
        v.state.sessions = vec![session("s1", "builder", AgentState::Working)];
        v.state
            .layout
            .create_space("Second".to_owned(), None, Some("/tmp".to_owned()));
        let (_, second) = v.state.layout.new_tab(Some("Logs".to_owned()));
        (first, second)
    });
    run(&view, cx, "panel.focus", &[("panel", "spaces")]).expect("focus spaces");
    assert!(bounds(&format!("pane-node-{}", first_pane.0)).is_some());

    click(cx, "space-node-0");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 0);
    click(cx, "tab-node-1-1");
    let (space, tab) = view.read_with(cx, |v, _| {
        (
            v.state.layout.active_space,
            v.state.layout.active_tab_index(),
        )
    });
    assert_eq!((space, tab), (1, 1));
    click(cx, &format!("pane-node-{}", first_pane.0));
    let focused: PaneId = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    assert_eq!(focused, first_pane);
    assert_ne!(focused, second_pane);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 0);
}

#[gpui::test]
fn agent_rows_jump_to_mounted_agents_and_pin_output(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let first = view.update(cx, |v, _| {
        let first = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(first, Some("s1".into()));
        v.state.sessions = vec![
            session("s1", "builder", AgentState::Idle),
            session("s2", "blocked", AgentState::Blocked),
        ];
        v.state.layout.new_tab(None);
        first
    });
    run(&view, cx, "panel.focus", &[("panel", "agents")]).expect("focus agents");
    assert!(top("agent-row-s2") < top("agent-row-s1"), "needs-you first");
    click(cx, "agent-row-s1");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.focused_pane_id()),
        first
    );

    click(cx, "agents-filter");
    click(cx, "agents-filter");
    assert!(bounds("agent-row-s1").is_none() && bounds("agent-row-s2").is_some());

    click(cx, "agent-output-s2");
    let pinned = view.read_with(cx, |v, _| v.panels.output.pinned.clone());
    assert_eq!(pinned.map(|k| k.id), Some("s2".to_owned()));
    assert!(bounds("dock-panel-output").is_some());
    view.update(cx, |v, _| {
        v.state.sessions.retain(|s| s.id.as_str() != "s2")
    });
    draw(cx);
    assert!(bounds("output-empty").is_some());
    click(cx, "output-follow");
    assert!(view.read_with(cx, |v, _| v.panels.output.pinned.is_none()));
}

#[gpui::test]
fn inbox_entries_locate_sources_update_badge_and_survive_restart(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    {
        let (view, cx) = fixture.open(cx);
        let blocked = session("s2", "reviewer", AgentState::Blocked);
        view.update(cx, |v, _| {
            v.state.sessions = vec![session("s1", "builder", AgentState::Idle), blocked.clone()];
            v.record_inbox_alert(&alert(&blocked, UnreadReason::NeedsReply));
            let gone = session("s9", "vanished", AgentState::Done);
            v.record_inbox_alert(&alert(&gone, UnreadReason::BackgroundDone));
        });
        run(&view, cx, "panel.focus", &[("panel", "inbox")]).expect("focus inbox");
        assert_eq!(selection(&view, cx).inbox_unread, Some(2));
        assert!(bounds("inbox-gone-2").is_some() && bounds("inbox-gone-1").is_none());

        click(cx, "inbox-entry-1");
        let focused = view.read_with(cx, |v, _| {
            v.state.layout.active_local_session_id().map(str::to_owned)
        });
        assert_eq!(focused.as_deref(), Some("s2"));
        assert_eq!(view.read_with(cx, |v, _| v.inbox_unread_count()), 1);

        click(cx, "inbox-entry-2");
        let banner = view.read_with(cx, |v, _| v.state.status_banner.clone());
        assert!(banner.unwrap_or_default().contains("no longer available"));
        assert_eq!(view.read_with(cx, |v, _| v.inbox_unread_count()), 0);
        view.update(cx, |v, _| v.flush_inbox()).expect("flush");
    }
    let (view, cx) = fixture.open(cx);
    run(&view, cx, "panel.focus", &[("panel", "inbox")]).expect("focus inbox");
    let restored = view.read_with(cx, |v, _| v.panels.inbox.inbox.entries().len());
    assert_eq!(restored, 2);
    assert_eq!(selection(&view, cx).inbox_unread, Some(0));
    assert!(bounds("inbox-entry-2").is_some());
    click(cx, "inbox-clear");
    assert!(bounds("inbox-empty").is_some());
}

#[gpui::test]
fn mark_all_read_updates_badge_and_actions_report_errors(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let blocked = session("s2", "reviewer", AgentState::Blocked);
    view.update(cx, |v, _| {
        v.state.sessions = vec![blocked.clone()];
        v.record_inbox_alert(&alert(&blocked, UnreadReason::NeedsReply));
        v.record_inbox_input_dropped(None, "GPU is offline; input was not sent");
    });
    run(&view, cx, "panel.focus", &[("panel", "inbox")]).expect("focus");
    assert_eq!(selection(&view, cx).inbox_unread, Some(2));
    click(cx, "inbox-mark-all");
    assert_eq!(selection(&view, cx).inbox_unread, Some(0));

    let err = run(&view, cx, "inbox.open_latest", &[]).expect_err("nothing unread");
    assert_eq!(err.code, desktop_error_code::ACTION_FAILED);
    assert!(err.message.contains("inbox.open_latest"), "{}", err.message);
    let err = run(&view, cx, "panel.focus", &[("panel", "nope")]).expect_err("unknown");
    assert!(err.message.contains("unknown panel"), "{}", err.message);
    run(&view, cx, "inbox.mark_all_read", &[]).expect("mark all");
    run(&view, cx, "inbox.clear", &[]).expect("clear");
    assert!(bounds("inbox-empty").is_some());
}

#[gpui::test]
fn panel_lifecycle_follows_layout_toggles_and_the_git_badge_handles_empty_dirs(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let empty = fixture.sandbox.root_dir().join("empty");
    std::fs::create_dir_all(&empty).expect("empty dir");
    view.update(cx, |v, _| {
        v.state.layout.spaces[0].default_cwd = Some(empty.display().to_string());
    });
    let focused = run(&view, cx, "panel.focus", &[("panel", "output")]).expect("focus output");
    assert_eq!(focused.selection.layout.as_deref(), Some("Default Copy"));
    cx.run_until_parked();
    draw(cx);
    let note = view.read_with(cx, |v, _| v.panels.git.state.clone());
    assert!(
        matches!(note, Some(crate::panels::GitPanelState::NotRepo(_))),
        "the badge loader still reads the empty folder: {note:?}"
    );

    run(&view, cx, "layout.toggle_panel", &[("panel", "output")]).expect("hide");
    assert!(bounds("dock-panel-output").is_none());
    run(
        &view,
        cx,
        "layout.toggle_panel",
        &[("panel", "output"), ("dock", "bottom")],
    )
    .expect("bottom");
    assert!(bounds("dock-bottom").is_some() && bounds("dock-panel-output").is_some());
    run(
        &view,
        cx,
        "layout.toggle_panel",
        &[("panel", "quick_reply")],
    )
    .expect("hide qr");
    assert!(
        bounds("dock-panel-output").is_some(),
        "bottom row without quick reply"
    );
}

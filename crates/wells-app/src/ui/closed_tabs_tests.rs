use std::collections::BTreeMap;

use gpui::{Entity, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId,
    SessionInfo, SessionMeta, TeamRole,
};
use wells_test_harness::{TestSandbox, write_script};

use super::{HIT_TARGETS, WellsAppView};
use crate::closed_tabs::{UnavailableReason, closed_tabs_path, load_closed_tabs};
use crate::layout::{PaneId, SplitAxis, SplitNode};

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

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn session(id: &str, kind: AgentKind, cwd: &str, running: bool) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-work")),
        labels: BTreeMap::new(),
        command: vec![if kind == AgentKind::Shell {
            "/bin/zsh".to_owned()
        } else {
            kind.to_string()
        }],
        cwd: cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process: if running {
            ProcessState::Running { pid: 7 }
        } else {
            ProcessState::Exited {
                exit_code: None,
                signal: Some("SIGTERM".into()),
                exited_at_ms: 2,
            }
        },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta {
            agent_kind: Some(kind),
            ..SessionMeta::default()
        },
    }
}

fn connect(v: &mut WellsAppView, sessions: Vec<SessionInfo>) {
    v.state.daemon_connected = true;
    v.state.apply_sessions(sessions);
}

fn split_tab(v: &mut WellsAppView, left: &str, right: &str) -> (PaneId, PaneId) {
    let first = v.state.layout.focused_pane_id();
    v.state
        .layout
        .assign_session_to_pane(first, Some(left.to_owned()));
    let second = v.state.layout.split_focused(SplitAxis::Vertical);
    v.panes.entry(second).or_default();
    v.state
        .layout
        .assign_session_to_pane(second, Some(right.to_owned()));
    v.state.layout.focus_pane(first);
    (first, second)
}

fn new_tab(v: &mut WellsAppView, session: Option<&str>) -> PaneId {
    let (_, pane) = v.state.layout.new_tab(None);
    v.panes.entry(pane).or_default();
    v.state
        .layout
        .assign_session_to_pane(pane, session.map(str::to_owned));
    pane
}

fn abc(cwd: &str) -> Vec<SessionInfo> {
    ["a", "b", "c"]
        .map(|id| session(id, AgentKind::Codex, cwd, true))
        .to_vec()
}

fn bounds_exist(selector: &str) -> bool {
    HIT_TARGETS.with(|targets| targets.borrow().contains_key(selector))
}

fn assert_split_restored(v: &WellsAppView) {
    let tabs = v.state.layout.tabs();
    assert_eq!(tabs.len(), 1, "the empty tab is replaced, not kept");
    let tab = v.state.layout.active_tab();
    let SplitNode::Split {
        axis,
        first,
        second,
        ..
    } = &tab.root
    else {
        panic!("split restored");
    };
    assert_eq!(*axis, SplitAxis::Vertical);
    let left = first.first_pane();
    assert_eq!(first.session_for_pane(left), Some("a"));
    assert_eq!(second.session_for_pane(second.first_pane()), Some("b"));
    assert_eq!(tab.focused_pane, left, "focus comes back to the same pane");
    assert!(
        v.spawning_panes.is_empty(),
        "live work is never started again"
    );
    assert!(v.closed_tabs.sent_resumes.is_empty());
}

#[gpui::test]
fn cmd_alt_t_restores_splits_focus_and_live_work_in_reverse_close_order(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    view.update_in(cx, |v, window, _| {
        connect(v, abc(&cwd));
        split_tab(v, "a", "b");
        new_tab(v, Some("c"));
        new_tab(v, None);
        v.close_tab_by_index(1, window);
        v.close_tab_by_index(0, window);
        assert_eq!(v.state.layout.tabs().len(), 1);
        assert_eq!(v.closed_tabs.recent().count(), 2);
        assert_eq!(v.sent_kill_targets.borrow().len(), 3);
    });

    cx.simulate_keystrokes("cmd-alt-t");
    draw(cx);
    view.update(cx, |v, _| assert_split_restored(v));

    view.update(cx, |v, _| {
        connect(v, abc(&cwd));
        let report = v.reopen_closed_tab(None).expect("second tab");
        assert_eq!(report.reattached.len(), 1);
        assert_eq!(report.reattached[0].1, "c");
        assert_eq!(v.state.layout.tabs().len(), 2);
        assert!(v.reopen_closed_tab(None).is_none());
        assert_eq!(
            v.state.status_banner.as_deref(),
            Some("No closed tabs to reopen.")
        );
    });
    let saved = load_closed_tabs(&closed_tabs_path(sandbox.state_dir()));
    assert!(saved.stack.is_empty());
    assert!(saved.warning.is_none());
}

fn seed_agent_and_shell(v: &mut WellsAppView, cwd: &str) {
    let mut agent = session("ag", AgentKind::Claude, cwd, false);
    agent.meta.agent_session_hash = Some("conv-42".into());
    agent.meta.team_id = Some("team-7".into());
    agent.meta.role = TeamRole::Lead;
    connect(v, vec![agent, session("sh", AgentKind::Shell, cwd, false)]);
    split_tab(v, "ag", "sh");
}

fn assert_resume_sent(v: &WellsAppView, agent_pane: PaneId, fake: &str, cwd: &str) {
    let (pane, params) = &v.closed_tabs.sent_resumes[0];
    assert_eq!(*pane, agent_pane);
    assert_eq!(params.command[0], fake, "only the fake CLI");
    assert_eq!(params.command[1..], ["--resume", "conv-42"]);
    assert_eq!(params.cwd.as_deref(), Some(cwd));
    assert_eq!(params.team_id.as_deref(), Some("team-7"));
    assert_eq!(params.role, Some(TeamRole::Lead));
    assert!(!v.archive_requested.contains("team-7"));
}

#[gpui::test]
fn ended_agents_resume_with_the_fake_cli_and_shells_offer_recovery(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = write_script(sandbox.bin_dir(), "claude", "exec /bin/sleep 30").expect("fake");
    let (view, cx) = open_view(cx, &sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let search = format!("{}:/usr/bin:/bin", sandbox.bin_dir().display());
    let (agent_pane, shell_pane) = view.update_in(cx, |v, window, _| {
        v.closed_tabs.search_path_override = Some(search.clone());
        seed_agent_and_shell(v, &cwd);
        new_tab(v, None);
        v.close_tab_by_index(0, window);
        v.archive_requested.insert("team-7".into());
        let report = v.reopen_closed_tab(None).expect("reopened");
        assert_eq!(report.resumed.len(), 1);
        assert_eq!(report.placeholders.len(), 1);
        (report.resumed[0], report.placeholders[0])
    });
    draw(cx);
    view.update(cx, |v, _| {
        assert_resume_sent(v, agent_pane, &fake.to_string_lossy(), &cwd);
        let placeholder = &v.closed_tabs.placeholders[&shell_pane];
        assert_eq!(placeholder.reason, UnavailableReason::PlainShell);
    });
    assert!(bounds_exist(&format!("restore-fresh-{}", shell_pane.0)));
    assert!(bounds_exist(&format!("restore-history-{}", shell_pane.0)));
    assert!(bounds_exist(&format!("restore-dismiss-{}", shell_pane.0)));

    view.update(cx, |v, _| {
        v.restore_spawn_failed(agent_pane, "Resume failed: offline");
        let failed = &v.closed_tabs.placeholders[&agent_pane];
        assert_eq!(
            failed.reason,
            UnavailableReason::ResumeFailed("Resume failed: offline".into())
        );
        v.restore_open_history(shell_pane);
        assert!(v.state.history.open);
        assert_eq!(v.state.history.query, "sh-work");
        v.state.history.close();
        v.restore_dismiss(shell_pane);
        assert!(!v.state.layout.contains_pane(shell_pane));
        assert_eq!(v.state.layout.active_tab().pane_count(), 1);
        v.restore_start_fresh(agent_pane);
        assert!(v.closed_tabs.placeholders.is_empty());
        assert!(v.spawning_panes.contains(&agent_pane));
    });
}

#[gpui::test]
fn cmd_w_on_the_last_pane_keeps_the_window_and_reopen_fills_it(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    view.update_in(cx, |v, window, _| {
        connect(v, vec![session("solo", AgentKind::Codex, &cwd, true)]);
        let pane = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(pane, Some("solo".into()));
        v.close_focused_pane(window);
        assert_eq!(v.state.layout.session_for_pane(pane), None);
        let report = v.reopen_closed_tab(None).expect("reopened");
        assert_eq!(report.reattached.len(), 1);
        assert_eq!(v.state.layout.tabs().len(), 1);
        assert_eq!(v.state.layout.active_session_id(), Some("solo"));
    });
}

#[gpui::test]
fn closing_the_last_tab_survives_a_restart_and_two_windows_restore_it_once(
    cx: &mut TestAppContext,
) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let live = vec![session("keep", AgentKind::Codex, &cwd, true)];
    {
        let (first, fcx) = open_view(cx, &sandbox);
        first.update_in(fcx, |v, window, _| {
            connect(v, live.clone());
            let pane = v.state.layout.focused_pane_id();
            v.state
                .layout
                .assign_session_to_pane(pane, Some("keep".into()));
            v.close_tab_by_index(0, window);
        });
    }
    let saved = load_closed_tabs(&closed_tabs_path(sandbox.state_dir()));
    assert_eq!(
        saved.stack.len(),
        1,
        "the last tab is saved before the window closes"
    );

    let (stale, scx) = open_view(cx, &sandbox);
    let stale_window = scx.window_handle();
    let stale_id = stale.read_with(scx, |v, _| v.closed_tabs.recent().next().map(|e| e.id));
    assert!(stale_id.is_some());

    let (other, ocx) = open_view(cx, &sandbox);
    other.update(ocx, |v, _| {
        connect(v, live.clone());
        let report = v.reopen_closed_tab(None).expect("restored after restart");
        assert_eq!(report.reattached[0].1, "keep");
    });

    let mut scx = VisualTestContext::from_window(stale_window, cx);
    stale.update(&mut scx, |v, _| {
        connect(v, live.clone());
        assert!(v.reopen_closed_tab(stale_id).is_none());
        assert_eq!(
            v.state.status_banner.as_deref(),
            Some("That closed tab was already reopened.")
        );
    });
}

#[gpui::test]
fn palette_lists_closed_tabs_and_reopens_the_picked_one(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open_view(cx, &sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    view.update_in(cx, |v, window, _| {
        let live = ["p1", "p2"].map(|id| session(id, AgentKind::Codex, &cwd, true));
        connect(v, live.to_vec());
        let first = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(first, Some("p1".into()));
        new_tab(v, Some("p2"));
        new_tab(v, None);
        v.close_tab_by_index(0, window);
        v.close_tab_by_index(0, window);
        let rows = v.palette_action_results("reopen");
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        assert!(titles.contains(&"Reopen Closed Tab"));
        assert!(titles.contains(&"Reopen Closed Tab · p1-work"));
        assert!(titles.contains(&"Reopen Closed Tab · p2-work"));
        let oldest = v.closed_tabs.recent().last().map(|e| e.id).expect("oldest");
        let report = v.reopen_closed_tab(Some(oldest)).expect("picked");
        assert_eq!(report.reattached[0].1, "p1");
        assert_eq!(v.closed_tabs.recent().count(), 1);
    });
}

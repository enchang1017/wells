use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wells_app::{
    AppBackend, AppBackendConfig, AppState, BackendCommand, BackendEvent, ClosePaneOutcome,
    MoveTabOutcome, PaneId, SplitAxis, TerminalGrid, WorkspaceLayout,
    fit_terminal_cells_with_metrics, terminal_metrics_for_font_size,
};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    TeamStore, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, AgentState, DaemonEvent, SessionKillParams, SessionListParams, SessionRemoveParams,
    SessionSpawnParams, TeamRole,
};
use wells_test_harness::{TestSandbox, wait_until};

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

async fn start_sandbox_daemon(
    paths: &RuntimePaths,
) -> tokio::task::JoinHandle<Result<(), wells_core::CoreError>> {
    let notifier: Arc<dyn Notifier> = Arc::new(MockNotifier::new());
    let server = DaemonServer::bind_with_notifier(
        paths.clone(),
        NotificationConfig {
            enabled: false,
            ..NotificationConfig::default()
        },
        notifier,
    )
    .await
    .expect("bind DaemonServer");
    tokio::spawn(async move { server.run().await })
}

async fn stop_sandbox_daemon(
    paths: &RuntimePaths,
    server_task: tokio::task::JoinHandle<Result<(), wells_core::CoreError>>,
) {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient for shutdown");
    let shutdown = rpc.shutdown(true).await.expect("server.shutdown");
    assert!(shutdown.shutting_down);
    drop(rpc);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("server task join")
        .expect("server clean exit");

    wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "socket and pid unlinked",
        || {
            let sock_gone = fs::symlink_metadata(&paths.socket_path).is_err();
            let pid_gone = fs::symlink_metadata(&paths.pid_path).is_err();
            async move { (sock_gone && pid_gone).then_some(()) }
        },
    )
    .await
    .expect("daemon files cleaned up");
}

fn drain_into_state(
    backend: &AppBackend,
    state: &mut AppState,
    grid: &mut TerminalGrid,
    seen_snapshot: &mut bool,
) -> Vec<BackendEvent> {
    let mut events = Vec::new();
    while let Some(ev) = backend.try_recv() {
        match &ev {
            BackendEvent::Connected(connected) => state.daemon_connected = *connected,
            BackendEvent::SessionsReplaced(sessions) => {
                state.apply_sessions(sessions.clone());
            }
            BackendEvent::DaemonEvent(daemon_ev) => {
                state.apply_event(daemon_ev);
            }
            BackendEvent::HistoryLoaded { sessions, teams } => {
                state.history.apply_loaded(sessions.clone(), teams.clone());
            }
            BackendEvent::InspectorLoaded(data) => {
                state.inspector_cache = Some(data.clone());
            }
            BackendEvent::PaneSnapshot {
                pane_id,
                bytes,
                scrollback_lines,
                ..
            } if *pane_id == PaneId(1) => {
                *seen_snapshot = true;
                grid.reset();
                grid.feed(bytes);
                if !grid.alternate_screen() {
                    grid.seed_scrollback_prefix(scrollback_lines);
                }
            }
            BackendEvent::PaneOutput { pane_id, bytes, .. } if *pane_id == PaneId(1) => {
                grid.feed(bytes);
            }
            BackendEvent::Banner(message)
            | BackendEvent::AttachFailed { message, .. }
            | BackendEvent::PaneSpawnFailed { message, .. } => {
                state.status_banner = Some(message.clone());
            }
            _ => {}
        }
        events.push(ev);
    }
    events
}

async fn wait_for(
    backend: &AppBackend,
    state: &mut AppState,
    grid: &mut TerminalGrid,
    seen_snapshot: &mut bool,
    description: &'static str,
    mut pred: impl FnMut(&AppState, &TerminalGrid, bool) -> bool,
) {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        description,
        || {
            drain_into_state(backend, state, grid, seen_snapshot);
            let ok = pred(state, grid, *seen_snapshot);
            async move { ok.then_some(()) }
        },
    )
    .await
    .unwrap_or_else(|err| {
        panic!(
            "{err}; banner={:?}; text={:?}; sessions={:?}",
            state.status_banner,
            grid.plain_text(),
            state
                .sessions
                .iter()
                .map(|session| session.name.clone())
                .collect::<Vec<_>>()
        );
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_backend_syncs_events_attaches_live_terminal_and_survives_client_close() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("app-echo")
        .expect("write interactive_echo mock agent");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "initial daemon connection",
        |state, _, _| state.daemon_connected,
    )
    .await;

    assert!(backend.send(BackendCommand::Spawn {
        name: Some("gpui-echo".into()),
        command: vec![echo_script.to_string_lossy().into_owned()],
        cols: 80,
        rows: 24,
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "blocked gpui-echo session",
        |state, _, _| {
            state.sessions.first().is_some_and(|top| {
                top.name.as_deref() == Some("gpui-echo") && top.status.state == AgentState::Blocked
            })
        },
    )
    .await;
    let echo_id = state.sessions[0].id.as_str().to_owned();

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: echo_id.clone(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "READY in pane snapshot",
        |_, grid, seen| seen && grid.plain_text().contains("READY"),
    )
    .await;

    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: b"hello-gpui\r".to_vec(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "ECHO:hello-gpui",
        |_, grid, _| grid.plain_text().contains("ECHO:hello-gpui"),
    )
    .await;

    let dropped_at = Instant::now();
    drop(backend);
    assert!(
        dropped_at.elapsed() < Duration::from_secs(2),
        "AppBackend::drop blocked the caller for {:?}",
        dropped_at.elapsed()
    );

    let mut verify_rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("daemon still reachable after AppBackend drop");
    let listed = verify_rpc
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .expect("session.list after AppBackend drop");
    let survivor = listed
        .sessions
        .iter()
        .find(|s| s.id.as_str() == echo_id)
        .expect("gpui-echo session still tracked by daemon");
    assert!(
        survivor.process.is_running(),
        "closing wells-app must never kill running agent sessions"
    );
    drop(verify_rpc);

    // 6. Clean daemon teardown & zero-leak check.
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_backend_reconnects_and_resyncs_after_daemon_restart() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

    // 1. Start daemon #1 and connect AppBackend.
    let server_task_1 = start_sandbox_daemon(&paths).await;
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });

    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "initial connection",
        |state, _, _| state.daemon_connected,
    )
    .await;

    stop_sandbox_daemon(&paths, server_task_1).await;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "disconnect notification",
        |state, _, _| !state.daemon_connected,
    )
    .await;

    // 3. Start daemon #2 on the same Unix socket and spawn a session on it.
    let server_task_2 = start_sandbox_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect to daemon #2");
    rpc.session_spawn(&wells_protocol::SessionSpawnParams {
        name: Some("post-restart".into()),
        command: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
        cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
        env: std::collections::BTreeMap::new(),
        cols: Some(80),
        rows: Some(24),
        ..Default::default()
    })
    .await
    .expect("spawn session on daemon #2");
    drop(rpc);

    // 4. Verify AppBackend automatically reconnects (Connected(true)) and resyncs sessions.
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "reconnect and resync post-restart",
        |state, _, _| {
            state.daemon_connected
                && state
                    .sessions
                    .iter()
                    .any(|session| session.name.as_deref() == Some("post-restart"))
        },
    )
    .await;

    drop(backend);
    stop_sandbox_daemon(&paths, server_task_2).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

async fn read_session_text(paths: &RuntimePaths, target: &str) -> String {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect for read");
    rpc.session_read(&wells_protocol::SessionReadParams {
        target: target.to_owned(),
        lines: Some(200),
        raw: false,
    })
    .await
    .map(|read| read.content)
    .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_sent_while_local_daemon_is_down_is_dropped_and_never_replayed() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let echo = sandbox
        .mock_agents()
        .write_interactive_echo("offline-echo")
        .expect("write echo agent");
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(1_500),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    assert!(backend.send(BackendCommand::SendText {
        target: "worker".into(),
        text: "offline-text".into(),
    }));
    assert!(backend.send(BackendCommand::QuickReply {
        target: "worker".into(),
        text: "offline-quick".into(),
        no_enter: false,
    }));
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: b"offline-raw\r".to_vec(),
    }));
    let mut dropped = Vec::new();
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "offline input dropped",
        || {
            while let Some(event) = backend.try_recv() {
                if let BackendEvent::InputDropped { message, .. } = event {
                    dropped.push(message);
                }
            }
            let done = dropped.len() == 3;
            async move { done.then_some(()) }
        },
    )
    .await
    .unwrap_or_else(|err| panic!("{err}: {dropped:?}"));
    assert!(dropped.iter().all(|m| m.contains("never replayed")));

    let server_task = start_sandbox_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    rpc.session_spawn(&wells_protocol::SessionSpawnParams {
        name: Some("worker".into()),
        command: vec![echo.to_string_lossy().into_owned()],
        cols: Some(80),
        rows: Some(24),
        ..Default::default()
    })
    .await
    .expect("spawn worker");
    drop(rpc);

    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "reconnect after restart",
        |state, _, _| state.daemon_connected,
    )
    .await;
    assert!(backend.send(BackendCommand::SendText {
        target: "worker".into(),
        text: "online-text".into(),
    }));
    let text = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "online text echoed",
        || {
            let paths = paths.clone();
            async move {
                let text = read_session_text(&paths, "worker").await;
                text.contains("ECHO:online-text").then_some(text)
            }
        },
    )
    .await
    .expect("online echo");
    assert!(!text.contains("offline"), "offline input replayed: {text}");

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_queued_while_daemon_is_down_runs_after_reconnect() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    assert!(backend.send(BackendCommand::Spawn {
        name: Some("queued-sleep".into()),
        command: vec!["/bin/sleep".into(), "30".into()],
        cols: 40,
        rows: 12,
    }));

    let server_task = start_sandbox_daemon(&paths).await;
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "queued spawn appears after daemon start",
        |state, _, _| {
            state
                .sessions
                .iter()
                .any(|session| session.name.as_deref() == Some("queued-sleep"))
        },
    )
    .await;

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_backend_syncs_team_hierarchy_and_promotes_lead() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    let team_store = TeamStore::open(&paths).expect("open TeamStore");
    let team = team_store
        .create_team("Alpha Squad", &cwd, None, Some("Core feature".into()))
        .expect("create team");

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let lead = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("alpha-lead".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Agy),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Lead),
            ..Default::default()
        })
        .await
        .expect("spawn lead")
        .session;
    team_store
        .add_member(&team.team_id, lead.id.clone(), true)
        .expect("add lead to team");

    let worker = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("alpha-worker".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Codex),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Worker),
            parent_session_id: Some(lead.id.clone()),
            ..Default::default()
        })
        .await
        .expect("spawn worker")
        .session;
    team_store
        .add_member(&team.team_id, worker.id.clone(), false)
        .expect("add worker to team");
    drop(rpc);

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "team lead and worker synced",
        |state, _, _| state.sessions.len() == 2,
    )
    .await;

    let tabs = state.team_tabs();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].label, "All");
    assert_eq!(tabs[1].label, "Alpha Squad");
    assert_eq!(tabs[1].running_count, 2);

    let sections = state.sidebar_sections();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].title, "Alpha Squad");
    assert_eq!(sections[0].rows[0].session_id, lead.id.as_str());
    assert!(sections[0].rows[0].is_lead);
    assert_eq!(sections[0].rows[0].depth, 0);
    assert_eq!(sections[0].rows[1].session_id, worker.id.as_str());
    assert!(!sections[0].rows[1].is_lead);
    assert_eq!(sections[0].rows[1].depth, 1);

    // Promote worker to Team Lead and verify live metadata + TeamStore update.
    assert!(backend.send(BackendCommand::PromoteLead {
        team_id: team.team_id.clone(),
        target: worker.id.as_str().to_owned(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "worker promoted to lead",
        |state, _, _| {
            state
                .session_by_id(worker.id.as_str())
                .is_some_and(|s| s.meta.role == TeamRole::Lead)
                && state
                    .session_by_id(lead.id.as_str())
                    .is_some_and(|s| s.meta.role == TeamRole::Worker)
        },
    )
    .await;

    let updated_team = team_store
        .load(&team.team_id)
        .expect("reload team")
        .expect("team exists");
    assert_eq!(updated_team.lead_session_id, Some(worker.id.clone()));

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_backend_quick_reply_clears_blocked_attention_and_writes_pty() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let qr_script = [
        r#"printf '\033]7501;state=blocked:app=mock-qr:message=Approve deploy?\033\\'"#,
        r#"printf 'READY\n'"#,
        r#"IFS= read -r line"#,
        r#"printf 'ECHO:%s\n' "$line""#,
        r#"sleep 30"#,
    ]
    .join("; ");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "daemon connected",
        |state, _, _| state.daemon_connected,
    )
    .await;

    assert!(backend.send(BackendCommand::Spawn {
        name: Some("needs-you-agent".into()),
        command: vec!["/bin/sh".into(), "-c".into(), qr_script],
        cols: 80,
        rows: 24,
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "session enters Needs You queue",
        |state, _, _| {
            state
                .needs_you_queue()
                .iter()
                .any(|item| item.display_name == "needs-you-agent")
        },
    )
    .await;
    let target_id = state.needs_you_queue()[0].session_id.clone();

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: target_id.clone(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "READY snapshot received",
        |_, grid, seen| seen && grid.plain_text().contains("READY"),
    )
    .await;

    // Dispatch QuickReply -> must write to PTY and transition Blocked -> Working.
    assert!(backend.send(BackendCommand::QuickReply {
        target: target_id.clone(),
        text: "approved-go".into(),
        no_enter: false,
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "QuickReply echoed and cleared Blocked state",
        |state, grid, _| {
            let cleared = state.session_by_id(&target_id).is_some_and(|s| {
                s.status.state == AgentState::Working && s.status.attention.is_none()
            });
            cleared && grid.plain_text().contains("ECHO:approved-go")
        },
    )
    .await;
    assert!(state.needs_you_queue().is_empty());

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_backend_loads_history_inspector_and_revives_session_and_team() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    let team_store = TeamStore::open(&paths).expect("open TeamStore");
    let team = team_store
        .create_team("Revive Crew", &cwd, None, Some("Test team revive".into()))
        .expect("create team");

    // Spawn a Lead and a Worker with persisted agent_session_hash values.
    // Use AgentKind::Shell with `/bin/sleep 30` so reviving executes the real sleep command
    // while preserving the persisted `agent_session_hash`, `team_id`, `role`, and `parent_session_id`.
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let orig_lead = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("crew-lead".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Shell),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Lead),
            agent_session_hash: Some("hash-lead-1001".into()),
            ..Default::default()
        })
        .await
        .expect("spawn orig lead")
        .session;
    team_store
        .add_member(&team.team_id, orig_lead.id.clone(), true)
        .expect("register orig lead");

    let orig_worker = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("crew-worker".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Shell),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Worker),
            parent_session_id: Some(orig_lead.id.clone()),
            agent_session_hash: Some("hash-worker-2002".into()),
            ..Default::default()
        })
        .await
        .expect("spawn orig worker")
        .session;
    team_store
        .add_member(&team.team_id, orig_worker.id.clone(), false)
        .expect("register orig worker");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "initial crew sessions loaded",
        |state, _, _| state.sessions.len() == 2,
    )
    .await;

    // 1. Verify RefreshHistory loads persisted sessions & teams off-thread.
    assert!(backend.send(BackendCommand::RefreshHistory));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "history loaded with persisted sessions and teams",
        |state, _, _| {
            state.history.sessions.len() >= 2
                && state
                    .history
                    .teams
                    .iter()
                    .any(|t| t.team_id == team.team_id)
        },
    )
    .await;

    // 2. Verify RefreshInspector loads persisted audit timeline for orig_lead.
    assert!(backend.send(BackendCommand::RefreshInspector {
        session_id: orig_lead.id.as_str().to_owned(),
        cwd: cwd.clone(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "inspector data loaded",
        |state, _, _| {
            state.inspector_cache.as_ref().is_some_and(|c| {
                c.session_id == orig_lead.id.as_str()
                    && !c.timeline.is_empty()
                    && c.persisted_hash.as_deref() == Some("hash-lead-1001")
            })
        },
    )
    .await;

    // 3. Kill orig_worker and revive it via BackendCommand::ReviveSession.
    rpc.session_kill(&SessionKillParams {
        target: orig_worker.id.to_string(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill orig_worker");

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "orig_worker exited",
        |state, _, _| {
            state
                .session_by_id(orig_worker.id.as_str())
                .is_some_and(|s| s.process.is_exited())
        },
    )
    .await;

    assert!(backend.send(BackendCommand::ReviveSession {
        session_id: orig_worker.id.as_str().to_owned(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "single worker revived with hash and role",
        |state, _, _| {
            state.sessions.iter().any(|s| {
                s.id != orig_worker.id
                    && s.name.as_deref() == Some("crew-worker")
                    && s.process.is_running()
                    && s.meta.agent_session_hash.as_deref() == Some("hash-worker-2002")
                    && s.meta.role == TeamRole::Worker
            })
        },
    )
    .await;

    let revived_worker_1_id = state
        .sessions
        .iter()
        .find(|s| s.name.as_deref() == Some("crew-worker") && s.process.is_running())
        .expect("revived worker")
        .id
        .clone();

    // 4. Kill BOTH lead and revived worker, then revive the entire team via BackendCommand::ReviveTeam.
    for target in [&orig_lead.id, &revived_worker_1_id] {
        rpc.session_kill(&SessionKillParams {
            target: target.to_string(),
            grace_ms: Some(100),
            force: true,
        })
        .await
        .expect("kill team member");
    }
    drop(rpc);

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "all team members exited before team revive",
        |state, _, _| state.sessions.iter().all(|s| s.process.is_exited()),
    )
    .await;

    assert!(backend.send(BackendCommand::ReviveTeam {
        team_id: team.team_id.clone(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "team revive leaves manually killed members down",
        |state, _, _| {
            state.status_banner.as_deref()
                == Some("Revived team Revive Crew: 0 started, 2 skipped (manually stopped)")
        },
    )
    .await;
    assert!(state.sessions.iter().all(|s| s.process.is_exited()));

    let updated_team = team_store
        .load(&team.team_id)
        .expect("load updated team")
        .expect("team exists");
    assert_eq!(updated_team.lead_session_id, Some(orig_lead.id.clone()));
    assert_eq!(
        updated_team.member_session_ids,
        vec![orig_lead.id, revived_worker_1_id]
    );

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_attach_keeps_the_previous_pane_writer() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("attach-echo")
        .expect("write interactive_echo mock agent");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "daemon connected",
        |state, _, _| state.daemon_connected,
    )
    .await;

    assert!(backend.send(BackendCommand::Spawn {
        name: Some("live-echo".into()),
        command: vec![echo_script.to_string_lossy().into_owned()],
        cols: 80,
        rows: 24,
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "live-echo blocked",
        |state, _, _| {
            state.sessions.first().is_some_and(|session| {
                session.name.as_deref() == Some("live-echo")
                    && session.status.state == AgentState::Blocked
            })
        },
    )
    .await;
    let echo_id = state.sessions[0].id.as_str().to_owned();

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: echo_id,
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "READY before failed attach",
        |_, grid, seen| seen && grid.plain_text().contains("READY"),
    )
    .await;

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: "missing-session".into(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "attach failure banner",
        |state, _, _| {
            state
                .status_banner
                .as_deref()
                .is_some_and(|banner| banner.contains("Attach failed"))
        },
    )
    .await;

    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: b"still-live\r".to_vec(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "old pane still echoes after failed attach",
        |_, grid, _| grid.plain_text().contains("ECHO:still-live"),
    )
    .await;

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_hydrates_preexisting_scrollback_lines_above_viewport() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let script =
        r#"i=1; while [ "$i" -le 60 ]; do printf 'HIST-%03d\n' "$i"; i=$((i + 1)); done; sleep 30"#;
    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("scrollback-pre".into()),
            command: vec!["/bin/sh".into(), "-c".into(), script.into()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn scrollback session")
        .session;

    // Wait until all 60 lines have been produced before AppBackend even attaches.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "all 60 pre-attach lines written to daemon screen",
        || {
            let sock = paths.socket_path.clone();
            let target = spawned.id.to_string();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let read = client
                    .session_read(&wells_protocol::SessionReadParams {
                        target,
                        lines: Some(200),
                        raw: false,
                    })
                    .await
                    .ok()?;
                read.content.contains("HIST-060").then_some(())
            }
        },
    )
    .await
    .expect("session produced HIST-060 before attach");
    drop(rpc);

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::new(80, 24);
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "daemon connected",
        |state, _, _| state.daemon_connected,
    )
    .await;

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: spawned.id.as_str().to_owned(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "pre-existing scrollback hydrated on attach",
        |_, grid, seen| seen && grid.plain_text().contains("HIST-060"),
    )
    .await;

    let rendered: Vec<String> = grid
        .rendered_lines()
        .into_iter()
        .map(|line| {
            line.runs
                .into_iter()
                .map(|run| run.text)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .filter(|line| !line.is_empty())
        .collect();

    assert!(
        rendered.len() >= 60,
        "expected >= 60 hydrated lines, got {} ({rendered:?})",
        rendered.len()
    );
    assert!(
        rendered.iter().any(|l| l == "HIST-001"),
        "missing earliest pre-attach line HIST-001 in {rendered:?}"
    );
    assert!(
        rendered.iter().any(|l| l == "HIST-030"),
        "missing mid-scrollback line HIST-030 in {rendered:?}"
    );
    assert_eq!(
        rendered.iter().filter(|l| l.as_str() == "HIST-060").count(),
        1,
        "visible row HIST-060 should not be duplicated: {rendered:?}"
    );
    assert_eq!(
        rendered.iter().filter(|l| l.as_str() == "HIST-045").count(),
        1,
        "visible row HIST-045 should not be duplicated: {rendered:?}"
    );

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_preserves_tui_modes_and_forwards_encoded_mouse_wheel() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    // Mock TUI (modeled after Claude Code): enables alternate screen, VT200/SGR mouse reporting,
    // bracketed paste, and application cursor keys BEFORE wells-app attaches, then reads one
    // 11-byte SGR mouse wheel report (`\x1b[<64;10;5M`) and echoes it visibly.
    let tui_script = [
        r#"stty -echo raw 2>/dev/null || true"#,
        r#"printf '\033[?1049h\033[?1000h\033[?1006h\033[?2004h\033[?1hTUI_READY\r\n'"#,
        r#"buf=$(dd bs=1 count=11 2>/dev/null | tr '\033' 'E')"#,
        r#"printf 'WHEEL_OK:%s\r\n' "$buf""#,
        r#"sleep 30"#,
    ]
    .join("; ");

    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("mock-claude-tui".into()),
            command: vec!["/bin/sh".into(), "-c".into(), tui_script],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn mock TUI session")
        .session;
    drop(rpc);

    // Wait until the TUI has entered alternate screen & rendered TUI_READY BEFORE attach.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "mock TUI printed TUI_READY before attach",
        || {
            let sock = paths.socket_path.clone();
            let target = spawned.id.to_string();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let read = client
                    .session_read(&wells_protocol::SessionReadParams {
                        target,
                        lines: Some(50),
                        raw: false,
                    })
                    .await
                    .ok()?;
                read.content.contains("TUI_READY").then_some(())
            }
        },
    )
    .await
    .expect("mock TUI ready before attach");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::new(80, 24);
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "daemon connected",
        |state, _, _| state.daemon_connected,
    )
    .await;

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: spawned.id.as_str().to_owned(),
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "TUI snapshot hydrated with live modes",
        |_, grid, seen| seen && grid.plain_text().contains("TUI_READY"),
    )
    .await;

    assert!(
        grid.alternate_screen(),
        "TerminalGrid must detect alternate screen immediately after attach snapshot"
    );
    assert_eq!(
        grid.mouse_protocol_mode(),
        vt100::MouseProtocolMode::PressRelease
    );
    assert_eq!(
        grid.mouse_protocol_encoding(),
        vt100::MouseProtocolEncoding::Sgr
    );
    assert!(grid.bracketed_paste());
    assert!(grid.application_cursor());
    assert!(grid.wants_pty_wheel());

    let wheel_bytes = wells_app::encode_mouse_wheel(
        grid.mouse_protocol_mode(),
        grid.mouse_protocol_encoding(),
        grid.alternate_screen(),
        grid.application_cursor(),
        true,
        10,
        5,
        1,
    )
    .expect("mouse wheel must encode for SGR TUI");
    assert_eq!(wheel_bytes, b"\x1b[<64;10;5M");

    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: wheel_bytes,
    }));

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "mock TUI received SGR mouse wheel event",
        |_, grid, _| grid.plain_text().contains("WHEEL_OK:E[<64;10;5M"),
    )
    .await;

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_into_pane_inherits_cwd_and_streams_directly_to_target_pane() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let nested_dir = sandbox.root_dir().join("inherited-workspace");
    fs::create_dir_all(&nested_dir).expect("create nested cwd");
    let nested_cwd = fs::canonicalize(&nested_dir)
        .expect("canonicalize nested cwd")
        .to_string_lossy()
        .into_owned();

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut pane_grids: HashMap<PaneId, TerminalGrid> = HashMap::new();
    let mut spawned_for_pane: HashMap<PaneId, String> = HashMap::new();

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "daemon connected",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::Connected(c) = ev {
                    state.daemon_connected = c;
                }
            }
            let ok = state.daemon_connected;
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("connected");

    let target_pane = state.layout.split_focused(SplitAxis::Horizontal);
    assert!(backend.send(BackendCommand::SpawnIntoPane {
        pane_id: target_pane,
        name: Some("split-cwd".into()),
        command: vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'CWD:%s\\nREADY_SPLIT\\n' \"$(pwd -P)\"; sleep 30".into(),
        ],
        cwd: Some(nested_cwd.clone()),
        cols: 80,
        rows: 24,
    }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "SpawnIntoPane streamed inherited cwd directly to target PaneId",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSpawned { pane_id, session } => {
                        spawned_for_pane.insert(pane_id, session.id.as_str().to_owned());
                        state.upsert_session(*session);
                    }
                    BackendEvent::PaneSnapshot { pane_id, bytes, .. } => {
                        let grid = pane_grids.entry(pane_id).or_default();
                        grid.reset();
                        grid.feed(&bytes);
                    }
                    BackendEvent::PaneOutput { pane_id, bytes, .. } => {
                        pane_grids.entry(pane_id).or_default().feed(&bytes);
                    }
                    _ => {}
                }
            }
            let text = pane_grids
                .get(&target_pane)
                .map(TerminalGrid::plain_text)
                .unwrap_or_default();
            let ok = spawned_for_pane.contains_key(&target_pane)
                && text.contains("READY_SPLIT")
                && text.contains("inherited-workspace");
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("target pane received inherited cwd output");

    let sid = spawned_for_pane
        .get(&target_pane)
        .expect("spawned session id");
    let info = state.session_by_id(sid).expect("session tracked in state");
    assert_eq!(info.cwd, nested_cwd);

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recursive_split_three_concurrent_panes_and_close_kills_only_closed_session() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("split-echo")
        .expect("write interactive_echo mock agent");
    let echo_cmd = vec![echo_script.to_string_lossy().into_owned()];

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut pane_grids: HashMap<PaneId, TerminalGrid> = HashMap::new();
    let mut pane_sessions: HashMap<PaneId, String> = HashMap::new();
    let mut detached_panes: Vec<PaneId> = Vec::new();

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "daemon connected",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::Connected(c) = ev {
                    state.daemon_connected = c;
                }
            }
            let ok = state.daemon_connected;
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("connected");

    // Build a 3-pane L-shaped recursive split tree: P1 | (P2 / P3).
    let p1 = state.layout.focused_pane_id();
    let p2 = state.layout.split_focused(SplitAxis::Horizontal);
    let p3 = state.layout.split_focused(SplitAxis::Vertical);
    assert_eq!(state.layout.pane_ids(), vec![p1, p2, p3]);

    for (idx, pane_id) in [p1, p2, p3].into_iter().enumerate() {
        assert!(backend.send(BackendCommand::SpawnIntoPane {
            pane_id,
            name: Some(format!("pane-agent-{}", idx + 1)),
            command: echo_cmd.clone(),
            cwd: Some(cwd.clone()),
            cols: 80,
            rows: 24,
        }));
    }

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "all 3 concurrent panes receive READY",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSpawned { pane_id, session } => {
                        let sid = session.id.as_str().to_owned();
                        pane_sessions.insert(pane_id, sid.clone());
                        state.layout.assign_session_to_pane(pane_id, Some(sid));
                        state.upsert_session(*session);
                    }
                    BackendEvent::PaneSnapshot { pane_id, bytes, .. } => {
                        let grid = pane_grids.entry(pane_id).or_default();
                        grid.reset();
                        grid.feed(&bytes);
                    }
                    BackendEvent::PaneOutput { pane_id, bytes, .. } => {
                        pane_grids.entry(pane_id).or_default().feed(&bytes);
                    }
                    BackendEvent::PaneDetached { pane_id, .. } => {
                        detached_panes.push(pane_id);
                    }
                    _ => {}
                }
            }
            let ok = [p1, p2, p3].iter().all(|pid| {
                pane_sessions.contains_key(pid)
                    && pane_grids
                        .get(pid)
                        .is_some_and(|g| g.plain_text().contains("READY"))
            });
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("all 3 panes attached and ready");

    // Send distinct inputs to each pane concurrently and verify independent routing.
    for (pane_id, token) in [(p1, "alpha"), (p2, "beta"), (p3, "gamma")] {
        assert!(backend.send(BackendCommand::SendRawInput {
            pane_id,
            bytes: format!("{token}\r").into_bytes(),
        }));
    }

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "each pane independently echoed its own token",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput { pane_id, bytes, .. } = ev {
                    pane_grids.entry(pane_id).or_default().feed(&bytes);
                }
            }
            let ok = [(p1, "ECHO:alpha"), (p2, "ECHO:beta"), (p3, "ECHO:gamma")]
                .iter()
                .all(|(pid, expected)| {
                    pane_grids
                        .get(pid)
                        .is_some_and(|g| g.plain_text().contains(expected))
                });
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("all 3 panes echoed independently");

    // Close P2 (Cmd+W) -> detach P2 and Kill its session only.
    let p2_session_id = pane_sessions.get(&p2).expect("p2 session id").clone();
    assert_eq!(
        state.layout.close_pane(p2),
        ClosePaneOutcome::ClosedPane {
            detached: vec![p2],
            new_focus: p3,
        }
    );
    assert!(backend.send(BackendCommand::DetachPane { pane_id: p2 }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "P2 detached event received",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneDetached { pane_id, .. } = ev {
                    detached_panes.push(pane_id);
                }
            }
            let ok = detached_panes.contains(&p2);
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("P2 detached");
    assert!(backend.send(BackendCommand::Kill {
        target: p2_session_id.clone(),
    }));

    // P3 must continue working after P2 is closed & killed.
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: p3,
        bytes: b"after-close\r".to_vec(),
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "P3 remains interactive after P2 closed",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput { pane_id, bytes, .. } = ev {
                    pane_grids.entry(pane_id).or_default().feed(&bytes);
                }
            }
            let ok = pane_grids
                .get(&p3)
                .is_some_and(|g| g.plain_text().contains("ECHO:after-close"));
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("P3 still live");

    // Verify P2's session process exited in the daemon after pane close.
    let mut verify_rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let listed = verify_rpc
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await
            .expect("session.list");
        let p2_exited = listed
            .sessions
            .iter()
            .find(|s| s.id.as_str() == p2_session_id)
            .is_none_or(|s| s.process.is_exited());
        if p2_exited {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closing a split pane must kill its daemon session"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(verify_rpc);

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

async fn wait_for_launcher_event<T>(
    backend: &AppBackend,
    description: &'static str,
    mut select: impl FnMut(BackendEvent) -> Option<T>,
) -> T {
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(10),
        description,
        || {
            let mut matched = None;
            while let Some(event) = backend.try_recv() {
                if let Some(value) = select(event) {
                    matched = Some(value);
                    break;
                }
            }
            async { matched }
        },
    )
    .await
    .expect(description)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_folder_launch_attaches_lead_and_joins_the_selected_same_folder_team() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use wells_app::backend::{FolderLaunch, LaunchDestination};

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().join("project");
    let alias = sandbox.root_dir().join("alias");
    let login_bin = sandbox.root_dir().join("login-bin");
    let executable = "wells-test-launch-adapter";
    fs::create_dir(&cwd).expect("create folder");
    symlink(&cwd, &alias).expect("create folder alias");
    fs::create_dir(&login_bin).expect("create login PATH folder");
    symlink("/bin/sleep", login_bin.join(executable)).expect("install CLI fixture on login PATH");
    let shadow = cwd.join(executable);
    fs::write(&shadow, "#!/bin/sh\nexit 71\n").expect("create cwd-local executable");
    fs::set_permissions(&shadow, fs::Permissions::from_mode(0o700)).expect("make it executable");
    let store = TeamStore::open(&paths).expect("open TeamStore");
    let other = store
        .create_team("Other Team", alias.to_str().unwrap(), None, None)
        .expect("create separate same-folder team");

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: [("PATH".into(), login_bin.to_str().unwrap().into())].into(),
        remote: None,
    });
    wait_for_launcher_event(&backend, "daemon connection", |event| {
        matches!(event, BackendEvent::Connected(true)).then_some(())
    })
    .await;

    let request = |destination, command| FolderLaunch {
        cwd: cwd.to_str().unwrap().into(),
        destination,
        name: None,
        command,
        agent_kind: None,
        extras: None,
    };
    let send = |pane_id, request| {
        assert!(backend.send(BackendCommand::LaunchIntoPane {
            pane_id: PaneId(pane_id),
            request,
            cols: 80,
            rows: 24,
        }));
    };

    send(
        1,
        request(
            LaunchDestination::NewTeam("Failed Team".into()),
            vec!["/nonexistent/wells-test-command".into()],
        ),
    );
    wait_for_launcher_event(&backend, "spawn rejected", |event| {
        matches!(
            event,
            BackendEvent::PaneSpawnFailed {
                pane_id: PaneId(1),
                ..
            }
        )
        .then_some(())
    })
    .await;
    assert_eq!(store.list_teams(false).unwrap().len(), 1);

    let running_command = || vec!["/bin/sleep".into(), "30".into()];
    send(
        1,
        FolderLaunch {
            agent_kind: Some(AgentKind::Codex),
            ..request(
                LaunchDestination::NewTeam("Lead Team".into()),
                vec![executable.into(), "30".into()],
            )
        },
    );
    let lead = wait_for_launcher_event(&backend, "launch lead", |event| {
        if let BackendEvent::PaneSpawned {
            pane_id: PaneId(1),
            session,
        } = event
        {
            return Some(session);
        }
        None
    })
    .await;
    assert_eq!(lead.meta.role, TeamRole::Lead);
    assert_eq!(lead.cwd, cwd.canonicalize().unwrap().to_str().unwrap());
    assert_eq!(
        lead.command[0],
        login_bin.join(executable).to_str().unwrap()
    );
    assert!(lead.process.is_running());
    assert!(lead.meta.parent_session_id.is_none());
    let team_id = lead.meta.team_id.clone().expect("lead team ID");
    assert_ne!(team_id, other.team_id);

    wait_for_launcher_event(&backend, "lead pane attached to real PTY", |event| {
        matches!(event,
            BackendEvent::PaneSnapshot { pane_id: PaneId(1), session_id, .. }
            if session_id == lead.id
        )
        .then_some(())
    })
    .await;

    assert!(backend.send(BackendCommand::InspectLaunchFolder {
        request_id: 17,
        cwd: sandbox.root_dir().to_str().unwrap().into(),
        preferred_team: Some(team_id.clone()),
    }));
    let folder = wait_for_launcher_event(&backend, "same-folder suggestions", |event| {
        if let BackendEvent::LaunchFolderInspected {
            request_id: 17,
            result,
        } = event
        {
            return Some(result.expect("resolve team folder over the fallback"));
        }
        None
    })
    .await;
    assert_eq!(folder.teams.len(), 2);
    assert!(
        folder
            .teams
            .iter()
            .any(|team| team.team_id == other.team_id)
    );
    assert!(folder.teams.iter().any(|team| team.team_id == team_id));

    send(
        2,
        request(
            LaunchDestination::ExistingTeam(team_id.clone()),
            running_command(),
        ),
    );
    let worker = wait_for_launcher_event(&backend, "launch worker", |event| {
        if let BackendEvent::PaneSpawned {
            pane_id: PaneId(2),
            session,
        } = event
        {
            return Some(session);
        }
        None
    })
    .await;
    assert_eq!(worker.meta.team_id.as_deref(), Some(team_id.as_str()));
    assert_eq!(worker.meta.role, TeamRole::Worker);
    assert_eq!(worker.meta.parent_session_id.as_ref(), Some(&lead.id));

    let team = store.load(&team_id).unwrap().expect("launched team");
    assert_eq!(team.lead_session_id.as_ref(), Some(&lead.id));
    assert_eq!(
        team.member_session_ids,
        [lead.id.clone(), worker.id.clone()]
    );
    assert_eq!(store.load(&other.team_id).unwrap(), Some(other.clone()));

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect verification client");
    rpc.session_kill(&SessionKillParams {
        target: lead.id.to_string(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill team lead");
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "lead exited",
        || {
            let socket = paths.socket_path.clone();
            let lead_id = lead.id.clone();
            async move {
                let mut client = DaemonClient::connect(&socket).await.ok()?;
                let listed = client
                    .session_list(&SessionListParams {
                        include_exited: false,
                    })
                    .await
                    .ok()?;
                (!listed.sessions.iter().any(|s| s.id == lead_id)).then_some(())
            }
        },
    )
    .await
    .expect("lead exited");

    send(
        3,
        request(
            LaunchDestination::ExistingTeam(team_id.clone()),
            running_command(),
        ),
    );
    let successor = wait_for_launcher_event(&backend, "join team with dead lead", |event| {
        if let BackendEvent::PaneSpawned {
            pane_id: PaneId(3),
            session,
        } = event
        {
            return Some(session);
        }
        None
    })
    .await;
    assert_eq!(successor.meta.team_id.as_deref(), Some(team_id.as_str()));
    assert_eq!(successor.meta.role, TeamRole::Lead);
    assert!(successor.meta.parent_session_id.is_none());
    let team = store.load(&team_id).unwrap().expect("team after takeover");
    assert_eq!(team.lead_session_id.as_ref(), Some(&successor.id));

    send(
        4,
        request(
            LaunchDestination::ExistingTeam(other.team_id.clone()),
            running_command(),
        ),
    );
    let first_member = wait_for_launcher_event(&backend, "join leaderless team", |event| {
        if let BackendEvent::PaneSpawned {
            pane_id: PaneId(4),
            session,
        } = event
        {
            return Some(session);
        }
        None
    })
    .await;
    assert_eq!(first_member.meta.role, TeamRole::Lead);
    let other_after = store.load(&other.team_id).unwrap().expect("other team");
    assert_eq!(other_after.lead_session_id.as_ref(), Some(&first_member.id));

    for session in [&worker, &successor, &first_member] {
        let _ = rpc
            .session_kill(&SessionKillParams {
                target: session.id.to_string(),
                grace_ms: Some(100),
                force: true,
            })
            .await;
    }
    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spaces_same_folder_coexist_with_team_and_standalone_sessions_and_detach_safely() {
    use wells_app::CloseSpaceOutcome;

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let shared_dir = sandbox.root_dir().join("shared-repo");
    fs::create_dir(&shared_dir).expect("create shared repo folder");
    let shared_cwd = shared_dir.to_string_lossy().into_owned();

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("spaces-echo")
        .expect("write interactive_echo mock agent");

    // Spawn 1 Team Lead, 1 Team Worker, and 1 Standalone session all inside the exact same folder.
    let (lead_id, worker_id, solo_id) = {
        let mut rpc = DaemonClient::connect(&paths.socket_path)
            .await
            .expect("connect DaemonClient");
        let lead = rpc
            .session_spawn(&SessionSpawnParams {
                name: Some("spaces-team-lead".into()),
                command: vec![echo_script.to_string_lossy().into_owned()],
                cwd: Some(shared_cwd.clone()),
                cols: Some(80),
                rows: Some(24),
                env: std::collections::BTreeMap::new(),
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-spaces".into()),
                team_name: Some("Spaces Team".into()),
                role: Some(TeamRole::Lead),
                parent_session_id: None,
                agent_session_hash: None,
                worktree_path: None,
                task_summary: Some("Coordinate repo".into()),
                labels: std::collections::BTreeMap::new(),
            })
            .await
            .expect("spawn team lead");
        let worker = rpc
            .session_spawn(&SessionSpawnParams {
                name: Some("spaces-team-worker".into()),
                command: vec!["/bin/sleep".into(), "30".into()],
                cwd: Some(shared_cwd.clone()),
                cols: Some(80),
                rows: Some(24),
                env: std::collections::BTreeMap::new(),
                agent_kind: Some(AgentKind::Codex),
                team_id: Some("team-spaces".into()),
                team_name: Some("Spaces Team".into()),
                role: Some(TeamRole::Worker),
                parent_session_id: Some(lead.session.id.clone()),
                agent_session_hash: None,
                worktree_path: None,
                task_summary: Some("Worker task".into()),
                labels: std::collections::BTreeMap::new(),
            })
            .await
            .expect("spawn team worker");
        let solo = rpc
            .session_spawn(&SessionSpawnParams {
                name: Some("spaces-solo".into()),
                command: vec![echo_script.to_string_lossy().into_owned()],
                cwd: Some(shared_cwd.clone()),
                cols: Some(80),
                rows: Some(24),
                env: std::collections::BTreeMap::new(),
                agent_kind: Some(AgentKind::Shell),
                team_id: None,
                team_name: None,
                role: Some(TeamRole::Solo),
                parent_session_id: None,
                agent_session_hash: None,
                worktree_path: None,
                task_summary: None,
                labels: std::collections::BTreeMap::new(),
            })
            .await
            .expect("spawn standalone session");
        (
            lead.session.id.as_str().to_owned(),
            worker.session.id.as_str().to_owned(),
            solo.session.id.as_str().to_owned(),
        )
    };

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grids: HashMap<PaneId, TerminalGrid> = HashMap::new();
    let mut snapshots: HashMap<PaneId, bool> = HashMap::new();

    // Wait for all 3 sessions to sync and the two echo sessions to reach Blocked state.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "all 3 sessions synced with blocked echo agents",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::Connected(c) => state.daemon_connected = c,
                    BackendEvent::SessionsReplaced(s) => {
                        state.apply_sessions(s);
                    }
                    BackendEvent::DaemonEvent(ev) => {
                        state.apply_event(&ev);
                    }
                    _ => {}
                }
            }
            let ready = state.daemon_connected
                && state
                    .session_by_id(&lead_id)
                    .is_some_and(|s| s.status.state == AgentState::Blocked)
                && state.session_by_id(&worker_id).is_some()
                && state
                    .session_by_id(&solo_id)
                    .is_some_and(|s| s.status.state == AgentState::Blocked);
            async move { ready.then_some(()) }
        },
    )
    .await
    .expect("daemon sessions synced");

    // Configure two distinct Spaces sharing the exact same `shared_cwd`:
    // - Space 1 ("Default"): split with Team Lead + Team Worker.
    // - Space 2 ("Debug Same Dir"): Standalone echo session.
    state.layout.spaces[0].default_cwd = Some(shared_cwd.clone());
    let lead_pane = state.layout.focused_pane_id();
    state
        .layout
        .assign_session_to_pane(lead_pane, Some(lead_id.clone()));
    let worker_pane = state.layout.split_focused(SplitAxis::Horizontal);
    state
        .layout
        .assign_session_to_pane(worker_pane, Some(worker_id.clone()));

    let (space2_id, solo_pane) = {
        let (sp, pane) =
            state
                .layout
                .create_space("Debug Same Dir", None, Some(shared_cwd.clone()));
        (sp.id.clone(), pane)
    };
    assert_ne!(state.layout.spaces[0].id, space2_id);
    state
        .layout
        .assign_session_to_pane(solo_pane, Some(solo_id.clone()));

    // Attach both echo panes to live daemon PTYs.
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: lead_pane,
        target: lead_id.clone(),
    }));
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: solo_pane,
        target: solo_id.clone(),
    }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "both Space panes attached and READY",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSnapshot {
                        pane_id,
                        bytes,
                        scrollback_lines,
                        ..
                    } => {
                        snapshots.insert(pane_id, true);
                        let g = grids.entry(pane_id).or_default();
                        g.reset();
                        g.feed(&bytes);
                        g.seed_scrollback_prefix(&scrollback_lines);
                    }
                    BackendEvent::PaneOutput { pane_id, bytes, .. } => {
                        grids.entry(pane_id).or_default().feed(&bytes);
                    }
                    _ => {}
                }
            }
            let ready = snapshots.get(&lead_pane).copied().unwrap_or(false)
                && snapshots.get(&solo_pane).copied().unwrap_or(false)
                && grids
                    .get(&lead_pane)
                    .is_some_and(|g| g.plain_text().contains("READY"))
                && grids
                    .get(&solo_pane)
                    .is_some_and(|g| g.plain_text().contains("READY"));
            async move { ready.then_some(()) }
        },
    )
    .await
    .expect("both space PTYs ready");

    // Send input exclusively to Space 2's active pane -> verify zero leakage to Space 1's hidden PTY.
    let active_pane = state.layout.focused_pane_id();
    assert_eq!(active_pane, solo_pane);
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: active_pane,
        bytes: b"space2-only\r".to_vec(),
    }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "ECHO:space2-only in Space 2 pane",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput { pane_id, bytes, .. } = ev {
                    grids.entry(pane_id).or_default().feed(&bytes);
                }
            }
            let echoed = grids
                .get(&solo_pane)
                .is_some_and(|g| g.plain_text().contains("ECHO:space2-only"));
            async move { echoed.then_some(()) }
        },
    )
    .await
    .expect("space 2 echoed input");
    assert!(
        !grids
            .get(&lead_pane)
            .expect("lead grid")
            .plain_text()
            .contains("space2-only"),
        "input sent to active Space 2 must never leak into Space 1's hidden PTY"
    );

    // Space summaries aggregate status per Space while Teams + Solo stay orthogonal.
    let summaries = state.space_summaries();
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].pane_count, 2);
    assert_eq!(summaries[0].needs_you_count, 1);
    assert_eq!(summaries[1].pane_count, 1);
    assert_eq!(summaries[1].needs_you_count, 1);
    assert!(summaries[1].active);
    let sections = state.sidebar_sections();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].team_id.as_deref(), Some("team-spaces"));
    assert_eq!(sections[1].team_id, None);

    // Delete Space 2 -> detach its pane, verify ALL 3 daemon sessions remain running!
    let detached = match state.layout.delete_space(&space2_id) {
        CloseSpaceOutcome::ClosedSpace { detached, .. } => detached,
        other => panic!("expected ClosedSpace, got {other:?}"),
    };
    assert_eq!(detached, vec![solo_pane]);
    for pane_id in detached {
        assert!(backend.send(BackendCommand::DetachPane { pane_id }));
    }

    let mut verify_rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect verify client");
    let listed = verify_rpc
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
        .expect("session.list");
    let running_ids: Vec<&str> = listed.sessions.iter().map(|s| s.id.as_str()).collect();
    assert!(running_ids.contains(&lead_id.as_str()));
    assert!(running_ids.contains(&worker_id.as_str()));
    assert!(
        running_ids.contains(&solo_id.as_str()),
        "deleting a Space must detach panes without killing underlying daemon sessions"
    );

    drop(verify_rpc);
    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn move_tab_keeps_daemon_session_alive_and_close_kill_terminates_pty() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("f28-tab-echo")
        .expect("write interactive_echo mock agent");

    let (sess_a_id, sess_b_id) = {
        let mut rpc = DaemonClient::connect(&paths.socket_path)
            .await
            .expect("connect DaemonClient");
        let a = rpc
            .session_spawn(&SessionSpawnParams {
                name: Some("tab-a-session".into()),
                command: vec![echo_script.to_string_lossy().into_owned()],
                cwd: Some(cwd.clone()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            })
            .await
            .expect("spawn tab-a session");
        let b = rpc
            .session_spawn(&SessionSpawnParams {
                name: Some("tab-b-session".into()),
                command: vec![echo_script.to_string_lossy().into_owned()],
                cwd: Some(cwd.clone()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            })
            .await
            .expect("spawn tab-b session");
        (
            a.session.id.as_str().to_owned(),
            b.session.id.as_str().to_owned(),
        )
    };

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grids: HashMap<PaneId, TerminalGrid> = HashMap::new();
    let mut snapshots: HashMap<PaneId, bool> = HashMap::new();

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "both sessions synced",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::Connected(c) => state.daemon_connected = c,
                    BackendEvent::SessionsReplaced(s) => {
                        state.apply_sessions(s);
                    }
                    BackendEvent::DaemonEvent(ev) => {
                        state.apply_event(&ev);
                    }
                    _ => {}
                }
            }
            let ok = state.daemon_connected
                && state.session_by_id(&sess_a_id).is_some()
                && state.session_by_id(&sess_b_id).is_some();
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("sessions synced");

    // Put sess_a in Tab 1 and sess_b in Tab 2, and attach both panes.
    let pane_a = state.layout.focused_pane_id();
    state
        .layout
        .assign_session_to_pane(pane_a, Some(sess_a_id.clone()));
    let (tab_b_id, pane_b) = state.layout.new_tab(Some("Worker Tab".into()));
    state
        .layout
        .assign_session_to_pane(pane_b, Some(sess_b_id.clone()));

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: pane_a,
        target: sess_a_id.clone(),
    }));
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: pane_b,
        target: sess_b_id.clone(),
    }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "pane_a and pane_b ready",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSnapshot {
                        pane_id,
                        bytes,
                        scrollback_lines,
                        ..
                    } => {
                        snapshots.insert(pane_id, true);
                        let g = grids.entry(pane_id).or_default();
                        g.reset();
                        g.feed(&bytes);
                        g.seed_scrollback_prefix(&scrollback_lines);
                    }
                    BackendEvent::PaneOutput { pane_id, bytes, .. } => {
                        grids.entry(pane_id).or_default().feed(&bytes);
                    }
                    _ => {}
                }
            }
            let ready = snapshots.get(&pane_a).copied().unwrap_or(false)
                && snapshots.get(&pane_b).copied().unwrap_or(false)
                && grids
                    .get(&pane_b)
                    .is_some_and(|g| g.plain_text().contains("READY"));
            async move { ready.then_some(()) }
        },
    )
    .await
    .expect("panes attached");

    // 1. Move Tab B to a newly created Space 2 -> session stays live & interactive!
    let space2_id = state
        .layout
        .create_space("Target Space", None, Some(cwd.clone()))
        .0
        .id
        .clone();
    assert!(matches!(
        state.layout.move_tab_to_space(tab_b_id, &space2_id),
        MoveTabOutcome::Moved {
            tab_id,
            replacement_pane: None,
            ..
        } if tab_id == tab_b_id
    ));
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: pane_b,
        bytes: b"after-space-move\r".to_vec(),
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "ECHO:after-space-move",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput { pane_id, bytes, .. } = ev {
                    grids.entry(pane_id).or_default().feed(&bytes);
                }
            }
            let ok = grids
                .get(&pane_b)
                .is_some_and(|g| g.plain_text().contains("ECHO:after-space-move"));
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("pane_b echoed after cross-space move");

    // 2. Close pane B (Cmd+W): detach its pane and Kill sess_b -> PTY terminates, sess_a stays alive!
    assert!(matches!(
        state.layout.close_pane(pane_b),
        ClosePaneOutcome::ClosedTab { .. }
    ));
    assert!(backend.send(BackendCommand::DetachPane { pane_id: pane_b }));
    assert!(backend.send(BackendCommand::Kill {
        target: sess_b_id.clone(),
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "sess_b terminated by Kill while sess_a remains alive",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::SessionsReplaced(s) => {
                        state.apply_sessions(s);
                    }
                    BackendEvent::DaemonEvent(ev) => {
                        state.apply_event(&ev);
                    }
                    _ => {}
                }
            }
            let b_exited = state
                .session_by_id(&sess_b_id)
                .is_some_and(|s| s.process.is_exited());
            let a_alive = state
                .session_by_id(&sess_a_id)
                .is_some_and(|s| s.process.is_running());
            async move { (b_exited && a_alive).then_some(()) }
        },
    )
    .await
    .expect("Kill terminated sess_b while preserving sess_a");

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn f31_font_zoom_triggers_real_pty_resize_and_zero_leaks() {
    let mut sandbox = TestSandbox::new().expect("create sandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "stty -echo; echo ZOOM_READY; while IFS= read -r line; do stty size; done"
                    .to_owned(),
            ],
            name: Some("zoom-pty".to_owned()),
            cwd: Some(cwd),
            cols: Some(80),
            rows: Some(24),
            env: std::collections::BTreeMap::new(),
            agent_kind: Some(AgentKind::Shell),
            team_id: None,
            team_name: None,
            role: None,
            parent_session_id: None,
            agent_session_hash: None,
            worktree_path: None,
            task_summary: None,
            labels: std::collections::BTreeMap::new(),
        })
        .await
        .expect("spawn zoom session");
    let session_id = spawned.session.id.as_str().to_owned();

    let mut config = AppBackendConfig::new(paths.clone());
    config.autostart_daemon = false;
    let backend = AppBackend::start_with_config(config);

    let pane_id = PaneId(1);
    let mut grid = TerminalGrid::default();
    let mut attached = false;

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id,
        target: session_id.clone(),
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(15),
        "ZOOM_READY snapshot",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSnapshot {
                        pane_id: pid,
                        bytes,
                        ..
                    } if pid == pane_id => {
                        attached = true;
                        grid.reset();
                        grid.feed(&bytes);
                    }
                    BackendEvent::PaneOutput {
                        pane_id: pid,
                        bytes,
                        ..
                    } if pid == pane_id => {
                        grid.feed(&bytes);
                    }
                    _ => {}
                }
            }
            let ok = attached && grid.plain_text().contains("ZOOM_READY");
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("attached zoom-pty");

    // 1. Default 13px font size on a 1000x600 viewport -> compute cols/rows and resize PTY.
    let mut layout = WorkspaceLayout::default();
    let (w13, h13) = terminal_metrics_for_font_size(layout.effective_terminal_font_size());
    let (cols_13, rows_13) =
        fit_terminal_cells_with_metrics(1000.0, 600.0, w13, h13).expect("13px cells");
    assert!(backend.send(BackendCommand::Resize {
        pane_id,
        cols: cols_13,
        rows: rows_13,
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "daemon PTY resized for 13px font",
        || {
            let sock = paths.socket_path.clone();
            let sid = session_id.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let list = client
                    .session_list(&SessionListParams {
                        include_exited: false,
                    })
                    .await
                    .ok()?;
                let s = list.sessions.iter().find(|s| s.id.as_str() == sid)?;
                (s.cols == cols_13 && s.rows == rows_13).then_some(())
            }
        },
    )
    .await
    .expect("13px PTY resize reflected in daemon");

    // 2. Zoom font in to 20px -> strictly fewer cols & rows -> triggers real PTY SIGWINCH resize!
    let zoomed = layout.zoom_terminal_font(7.0);
    assert_eq!(zoomed, 20.0);
    let (w20, h20) = terminal_metrics_for_font_size(zoomed);
    let (cols_20, rows_20) =
        fit_terminal_cells_with_metrics(1000.0, 600.0, w20, h20).expect("20px cells");
    assert!(cols_20 < cols_13 && rows_20 < rows_13);

    assert!(backend.send(BackendCommand::Resize {
        pane_id,
        cols: cols_20,
        rows: rows_20,
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "daemon PTY resized for 20px zoomed font",
        || {
            let sock = paths.socket_path.clone();
            let sid = session_id.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let list = client
                    .session_list(&SessionListParams {
                        include_exited: false,
                    })
                    .await
                    .ok()?;
                let s = list.sessions.iter().find(|s| s.id.as_str() == sid)?;
                (s.cols == cols_20 && s.rows == rows_20).then_some(())
            }
        },
    )
    .await
    .expect("20px zoomed PTY resize reflected in daemon");

    // Probe actual kernel PTY dimensions inside the shell via `stty size` (`<rows> <cols>`).
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id,
        bytes: b"check\r".to_vec(),
    }));
    let expected_stty = format!("{rows_20} {cols_20}");
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "shell stty size matches zoomed PTY dimensions",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput {
                    pane_id: pid,
                    bytes,
                    ..
                } = ev
                    && pid == pane_id
                {
                    grid.feed(&bytes);
                }
            }
            let ok = grid.plain_text().contains(&expected_stty);
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("live PTY ioctl TIOCSWINSZ matches zoomed 20px grid");

    // 3. Reset font back to 13px -> PTY resizes back cleanly.
    let reset = layout.reset_terminal_font_size();
    assert_eq!(reset, 13.0);
    assert!(backend.send(BackendCommand::Resize {
        pane_id,
        cols: cols_13,
        rows: rows_13,
    }));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "daemon PTY resized back to 13px default",
        || {
            let sock = paths.socket_path.clone();
            let sid = session_id.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let list = client
                    .session_list(&SessionListParams {
                        include_exited: false,
                    })
                    .await
                    .ok()?;
                let s = list.sessions.iter().find(|s| s.id.as_str() == sid)?;
                (s.cols == cols_13 && s.rows == rows_13).then_some(())
            }
        },
    )
    .await
    .expect("reset PTY resize reflected in daemon");

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[test]
fn f33_keymap_path_env_load_save_conflict_and_invalid_file_preservation() {
    use wells_app::{
        ActionRegistry, ENV_WELLS_KEYMAP_PATH, EffectiveKeymap, KeyChord, ShortcutAction,
        detect_keymap_conflicts, resolve_keymap_path_with_env,
    };

    let mut sandbox = TestSandbox::new().expect("create sandbox");
    let keymap_path = sandbox.root_dir().join("keymap.json");
    let keymap_path_str = keymap_path.to_string_lossy().into_owned();

    // 1. WELLS_KEYMAP_PATH resolves into the isolated sandbox.
    let resolved = resolve_keymap_path_with_env(|key| match key {
        ENV_WELLS_KEYMAP_PATH => Some(keymap_path_str.clone()),
        _ => None,
    });
    assert_eq!(resolved.as_deref(), Some(keymap_path.as_path()));

    // Missing file cleanly returns conflict-free defaults with zero warnings.
    let initial = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(initial.warning.is_none());
    assert!(initial.keymap.conflicts().is_empty());
    assert_eq!(initial.keymap.resolve(true, false, false, false, "f"), None);

    // 2. Write custom bindings including an overlapping-context conflict and verify detection.
    let mut custom = EffectiveKeymap::defaults();
    custom
        .set_binding(
            "pane.split_right",
            Some(KeyChord::parse("cmd+shift+r").expect("valid chord")),
        )
        .expect("rebind split_right");
    custom
        .set_binding(
            "pane.split_down",
            Some(KeyChord::parse("cmd+b").expect("valid chord")),
        )
        .expect("rebind split_down to conflict with cmd+b");
    custom
        .set_binding("terminal.clear", None)
        .expect("unbind terminal.clear");
    custom.save_to_path(&keymap_path).expect("save keymap.json");

    let loaded = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(loaded.warning.is_none());
    assert_eq!(
        loaded.keymap.resolve(true, true, false, false, "r"),
        Some(ShortcutAction::SplitRight)
    );
    assert_eq!(loaded.keymap.resolve(true, false, false, false, "k"), None);
    let conflicts = detect_keymap_conflicts(&loaded.keymap);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].chord, KeyChord::parse("cmd+b").unwrap());

    // ActionRegistry search reflects live custom chord.
    let hits = ActionRegistry::search(&loaded.keymap, "⌘⇧R");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "pane.split_right");

    // 3. Resolve conflict, reset to defaults, and confirm disk round-trip.
    let mut restored = loaded.keymap;
    restored.reset_to_defaults();
    restored
        .save_to_path(&keymap_path)
        .expect("save reset keymap");
    let reloaded = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(reloaded.warning.is_none());
    assert!(!reloaded.keymap.has_overrides());
    assert!(reloaded.keymap.conflicts().is_empty());

    // 4. Malformed file falls back to defaults without touching bytes on disk.
    let broken_path = sandbox.root_dir().join("broken-keymap.json");
    let broken_bytes = "{ broken: true, missing_quotes";
    std::fs::write(&broken_path, broken_bytes).expect("write malformed keymap");
    let broken_report = EffectiveKeymap::load_from_path(&broken_path);
    assert_eq!(broken_report.keymap, EffectiveKeymap::defaults());
    let warning = broken_report.warning.expect("malformed warning");
    assert!(warning.fell_back_to_defaults);
    assert_eq!(
        std::fs::read_to_string(&broken_path).expect("read broken file"),
        broken_bytes
    );

    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f32_media_image_and_special_file_paths_deliver_to_live_pty_and_cleanup() {
    use wells_app::{
        MediaPasteSource, PastedImageFormat, PendingMediaPaste, StagedMediaTracker,
        check_media_paste_target,
    };

    let mut sandbox = TestSandbox::new().expect("create sandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    // Create real special-character files inside sandbox + a staged temp PNG image.
    let drop_dir = sandbox.root_dir().join("drop space (v1)");
    fs::create_dir_all(&drop_dir).expect("create drop dir");
    let file_a = drop_dir.join("it's $HOME.txt");
    let file_b = drop_dir.join("測試檔案 [1].md");
    fs::write(&file_a, b"alpha").expect("write file_a");
    fs::write(&file_b, b"beta").expect("write file_b");

    let staging_dir = sandbox.root_dir().join("media-stage");
    let mut tracker = StagedMediaTracker::new(staging_dir.clone());
    let mut png_bytes = Vec::new();
    png_bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_bytes.extend_from_slice(&13u32.to_be_bytes());
    png_bytes.extend_from_slice(b"IHDR");
    png_bytes.extend_from_slice(&4u32.to_be_bytes());
    png_bytes.extend_from_slice(&4u32.to_be_bytes());
    png_bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    let staged_img = tracker
        .stage_image(&png_bytes, PastedImageFormat::Png)
        .expect("stage png in sandbox");
    assert!(staged_img.path.exists());

    // Spawn a real interactive shell that reads a line, parses shell-escaped paths with `eval`,
    // and prints each resolved path + confirms the files exist on disk.
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient");
    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f32-live-pty".to_owned()),
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "stty -echo; printf 'READY_F32\\n'; while IFS= read -r line; do eval \"set -- $line\"; for p in \"$@\"; do if [ -f \"$p\" ]; then printf 'OK:%s\\n' \"$p\"; else printf 'MISS:%s\\n' \"$p\"; fi; done; printf 'DONE_LINE\\n'; done".to_owned(),
            ],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(180),
            rows: Some(24),
            env: std::collections::BTreeMap::new(),
            agent_kind: Some(AgentKind::Shell),
            team_id: None,
            team_name: None,
            role: None,
            parent_session_id: None,
            agent_session_hash: None,
            worktree_path: None,
            task_summary: None,
            labels: std::collections::BTreeMap::new(),
        })
        .await
        .expect("spawn f32 live shell");
    let session = spawned.session;
    let session_id = session.id.as_str().to_owned();
    drop(rpc);

    let mut cfg = AppBackendConfig::new(paths.clone());
    cfg.autostart_daemon = false;
    let backend = AppBackend::start_with_config(cfg);
    let pane_id = PaneId(1);
    let mut grid = TerminalGrid::new(180, 24);

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id,
        target: session_id.clone(),
    }));

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "live f32 PTY prints READY_F32",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSnapshot {
                        pane_id: pid,
                        bytes,
                        ..
                    }
                    | BackendEvent::PaneOutput {
                        pane_id: pid,
                        bytes,
                        ..
                    } if pid == pane_id => grid.feed(&bytes),
                    _ => {}
                }
            }
            let ready = grid.plain_text().contains("READY_F32");
            async move { ready.then_some(()) }
        },
    )
    .await
    .expect("f32 live PTY ready");

    // 1. Validate local target and deliver staged PNG + multi-file special paths into the live PTY.
    let target = check_media_paste_target(pane_id, Some(&session), None).expect("local target");
    let pending = PendingMediaPaste::from_paths(
        target,
        &[staged_img.path.clone(), file_a.clone(), file_b.clone()],
        MediaPasteSource::DroppedFiles,
    )
    .expect("build pending paste");

    let mut payload = pending.encode_for_pty(false);
    payload.push(b'\r');
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id,
        bytes: payload,
    }));

    let expect_img = format!("OK:{}", staged_img.path.display());
    let expect_a = format!("OK:{}", file_a.display());
    let expect_b = format!("OK:{}", file_b.display());

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "live PTY resolves all 3 shell-escaped paths on disk",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput {
                    pane_id: pid,
                    bytes,
                    ..
                } = ev
                    && pid == pane_id
                {
                    grid.feed(&bytes);
                }
            }
            let text = grid.plain_text();
            let all_ok =
                text.contains(&expect_img) && text.contains(&expect_a) && text.contains(&expect_b);
            async move { all_ok.then_some(()) }
        },
    )
    .await
    .expect("live PTY received exact shell-escaped paths and verified files exist");

    // 2. Cleanup staged image via tracker drop and verify zero leftover staged files.
    let staged_path = staged_img.path.clone();
    drop(tracker);
    assert!(
        !staged_path.exists(),
        "dropping StagedMediaTracker must delete staged PNG file"
    );

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f34_preferences_persistence_corrupt_recovery_and_live_pty_typography_resize() {
    use wells_app::{
        AppPreferences, ENV_WELLS_PREFERENCES_PATH, NotificationSound, ThemePreset,
        resolve_preferences_path_with_env, terminal_metrics_for_preferences,
    };

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

    // 1. Verify WELLS_PREFERENCES_PATH env resolution + save/restart round-trip + corrupt recovery.
    let prefs_file = sandbox.state_dir().join("f34-preferences.json");
    let resolved = resolve_preferences_path_with_env(|key| {
        (key == ENV_WELLS_PREFERENCES_PATH).then(|| prefs_file.to_string_lossy().into_owned())
    })
    .expect("resolve WELLS_PREFERENCES_PATH");
    assert_eq!(resolved, prefs_file);

    let saved_prefs = AppPreferences {
        font_family: "Menlo".to_owned(),
        font_size_px: 18.0,
        line_height_multiplier: 1.75,
        cell_width_scale: 1.25,
        scroll_lines_per_tick: 8,
        natural_scroll: false,
        theme_id: ThemePreset::Nord,
        sound_enabled: true,
        sound_preset: NotificationSound::Glass,
        notifications_enabled: true,
        notify_on_needs_you: true,
        notify_on_complete: true,
        notify_when_focused: false,
    };
    saved_prefs
        .save_to_path(&resolved)
        .expect("atomically save preferences.json");
    let reloaded = AppPreferences::load_from_path(&resolved);
    assert!(reloaded.warning.is_none());
    assert_eq!(reloaded.preferences, saved_prefs);

    let corrupt_file = sandbox.state_dir().join("f34-corrupt.json");
    let corrupt_payload = "{ not valid json ::: preserve me";
    fs::write(&corrupt_file, corrupt_payload).expect("write corrupt preferences");
    let corrupt_report = AppPreferences::load_from_path(&corrupt_file);
    assert_eq!(corrupt_report.preferences, AppPreferences::default());
    assert!(
        corrupt_report
            .warning
            .as_ref()
            .is_some_and(|w| w.fell_back_to_defaults)
    );
    assert_eq!(
        fs::read_to_string(&corrupt_file).expect("corrupt file preserved"),
        corrupt_payload
    );

    // 2. Start real daemon + PTY child reporting TIOCSWINSZ `stty size` on typography changes.
    let server_task = start_sandbox_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient");

    let default_prefs = AppPreferences::default();
    let (w_def, h_def) = terminal_metrics_for_preferences(
        default_prefs.font_size_px,
        default_prefs.line_height_multiplier,
        default_prefs.cell_width_scale,
    );
    let (cols_def, rows_def) =
        fit_terminal_cells_with_metrics(1000.0, 600.0, w_def, h_def).expect("default cells");

    let (w_big, h_big) = terminal_metrics_for_preferences(
        saved_prefs.font_size_px,
        saved_prefs.line_height_multiplier,
        saved_prefs.cell_width_scale,
    );
    let (cols_big, rows_big) =
        fit_terminal_cells_with_metrics(1000.0, 600.0, w_big, h_big).expect("scaled cells");
    assert!(
        cols_big < cols_def && rows_big < rows_def,
        "larger font/line-height/cell-width must shrink PTY cell grid: def=({cols_def},{rows_def}) big=({cols_big},{rows_big})"
    );

    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f34-pty-resize".to_owned()),
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "stty -echo; trap 'printf \"WINCH:%s\\n\" \"$(stty size)\"' WINCH; printf 'READY:%s\\n' \"$(stty size)\"; while IFS= read -r _; do printf 'SIZE:%s\\n' \"$(stty size)\"; done".to_owned(),
            ],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(cols_def),
            rows: Some(rows_def),
            env: std::collections::BTreeMap::new(),
            agent_kind: Some(AgentKind::Shell),
            team_id: None,
            team_name: None,
            role: None,
            parent_session_id: None,
            agent_session_hash: None,
            worktree_path: None,
            task_summary: None,
            labels: std::collections::BTreeMap::new(),
        })
        .await
        .expect("spawn f34 PTY resize shell");
    let session_id = spawned.session.id.as_str().to_owned();
    drop(rpc);

    let mut cfg = AppBackendConfig::new(paths.clone());
    cfg.autostart_daemon = false;
    let backend = AppBackend::start_with_config(cfg);
    let pane_id = PaneId(1);
    let mut grid = TerminalGrid::new(cols_def, rows_def);

    assert!(backend.send(BackendCommand::AttachPane {
        pane_id,
        target: session_id.clone(),
    }));

    let expected_initial = format!("READY:{rows_def} {cols_def}");
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "initial PTY reports default typography size",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::PaneSnapshot {
                        pane_id: pid,
                        bytes,
                        ..
                    }
                    | BackendEvent::PaneOutput {
                        pane_id: pid,
                        bytes,
                        ..
                    } if pid == pane_id => grid.feed(&bytes),
                    _ => {}
                }
            }
            let ok = grid.plain_text().contains(&expected_initial);
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("initial PTY size reported");

    // Apply live typography preference resize (font_size + line_height + cell_width_scale).
    grid.resize(cols_big, rows_big);
    assert!(backend.send(BackendCommand::Resize {
        pane_id,
        cols: cols_big,
        rows: rows_big,
    }));
    // Trigger an explicit read-line echo in case SIGWINCH arrived while shell was in read.
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id,
        bytes: b"\r".to_vec(),
    }));

    let expected_winch = format!("WINCH:{rows_big} {cols_big}");
    let expected_size = format!("SIZE:{rows_big} {cols_big}");
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "live PTY reports updated TIOCSWINSZ after typography preference change",
        || {
            while let Some(ev) = backend.try_recv() {
                if let BackendEvent::PaneOutput {
                    pane_id: pid,
                    bytes,
                    ..
                } = ev
                    && pid == pane_id
                {
                    grid.feed(&bytes);
                }
            }
            let text = grid.plain_text();
            let ok = text.contains(&expected_winch) || text.contains(&expected_size);
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("PTY received TIOCSWINSZ with updated typography cell grid");

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f29_address_jump_resolves_unmounted_to_new_tab_and_mounted_to_pane() {
    use wells_app::{AddressJumpOutcome, resolve_address_target};

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;

    let mut cfg = AppBackendConfig::new(paths.clone());
    cfg.autostart_daemon = false;
    let backend = AppBackend::start_with_config(cfg);
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "initial daemon connection",
        |state, _, _| state.daemon_connected,
    )
    .await;

    // 1. Spawn 2 real OS sessions on the live daemon: one mounted in PaneId(1), one pure
    //    background (unpaned) session printing a unique marker and staying alive.
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let main_spawn = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f29-main".to_owned()),
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "printf 'MAIN_READY\\n'; sleep 60".to_owned(),
            ],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn main session");
    let bg_spawn = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f29-bg-worker".to_owned()),
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "printf 'BG_MARKER_7501\\n'; sleep 60".to_owned(),
            ],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn background session");
    let main_id = main_spawn.session.id.as_str().to_owned();
    let bg_id = bg_spawn.session.id.as_str().to_owned();
    let main_addr = main_spawn
        .session
        .address
        .clone()
        .expect("main short address");
    let bg_addr = bg_spawn.session.address.clone().expect("bg short address");
    drop(rpc);

    assert!(backend.send(BackendCommand::Refresh));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "both real sessions synced to AppState",
        |state, _, _| {
            state.session_by_id(&main_id).is_some() && state.session_by_id(&bg_id).is_some()
        },
    )
    .await;

    // Mount ONLY `main_id` into PaneId(1); leave `bg_id` unpaned in background.
    state
        .layout
        .assign_session_to_pane(PaneId(1), Some(main_id.clone()));
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: main_id.clone(),
    }));
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen_snapshot,
        "main pane receives MAIN_READY",
        |_, grid, seen| seen && grid.plain_text().contains("MAIN_READY"),
    )
    .await;

    // 2. Address resolution distinguishes mounted vs unmounted sessions.
    assert_eq!(
        resolve_address_target(&bg_addr, &state.sessions, &state.layout),
        AddressJumpOutcome::OpenInTab {
            session_id: bg_id.clone(),
        }
    );
    assert_eq!(
        resolve_address_target(&main_addr, &state.sessions, &state.layout),
        AddressJumpOutcome::FocusPane {
            pane_id: PaneId(1),
            session_id: main_id.clone(),
        }
    );

    // 3. Opening the unmounted session in a new tab makes its address resolve to that pane.
    let (_bg_tab_id, bg_pane) = state.layout.open_session_in_new_tab(&bg_id);
    assert_eq!(state.layout.tabs().len(), 2);
    assert_eq!(state.layout.active_session_id(), Some(bg_id.as_str()));
    assert_eq!(
        resolve_address_target(&bg_addr, &state.sessions, &state.layout),
        AddressJumpOutcome::FocusPane {
            pane_id: bg_pane,
            session_id: bg_id.clone(),
        }
    );

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f30_real_daemon_subagent_unread_and_reconnect_deduplication() {
    use wells_app::{
        AgentJumpTarget, AgentStatusFilter, UnreadReason, collect_global_agents, resolve_agent_jump,
    };

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();

    // 1. Start a focused parent session + unfocused child subagents emitting real OSC 7501
    //    `working -> done` and `working -> blocked` transitions on the live daemon.
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let parent = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f30-parent".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Claude),
            ..Default::default()
        })
        .await
        .expect("spawn parent")
        .session;
    let parent_id = parent.id.as_str().to_owned();

    let sub_done_script = [
        r#"printf '\033]7501;state=working:app=mock-sub:message=Compiling\033\\'"#,
        r#"sleep 0.2"#,
        r#"printf '\033]7501;state=done:app=mock-sub:message=Tests passed\033\\'"#,
        r#"sleep 30"#,
    ]
    .join("; ");
    let sub_done = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f30-sub-done".into()),
            command: vec!["/bin/sh".into(), "-c".into(), sub_done_script],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Codex),
            parent_session_id: Some(parent.id.clone()),
            ..Default::default()
        })
        .await
        .expect("spawn sub-done")
        .session;
    let sub_done_id = sub_done.id.as_str().to_owned();

    let sub_blocked_script = [
        r#"printf '\033]7501;state=working:app=mock-sub:message=Checking\033\\'"#,
        r#"sleep 0.2"#,
        r#"printf '\033]7501;state=blocked:app=mock-sub:message=Approve schema?\033\\'"#,
        r#"sleep 30"#,
    ]
    .join("; ");
    let sub_blocked = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("f30-sub-blocked".into()),
            command: vec!["/bin/sh".into(), "-c".into(), sub_blocked_script],
            cwd: Some(cwd.clone()),
            agent_kind: Some(AgentKind::Codex),
            parent_session_id: Some(parent.id.clone()),
            ..Default::default()
        })
        .await
        .expect("spawn sub-blocked")
        .session;
    let sub_blocked_id = sub_blocked.id.as_str().to_owned();
    drop(rpc);

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let pane1 = state.layout.focused_pane_id();
    state
        .layout
        .assign_session_to_pane(pane1, Some(parent_id.clone()));

    let mut emitted_alerts = Vec::new();
    wait_until(
        Duration::from_secs(6),
        Duration::from_millis(15),
        "subagents reach Done and Blocked on live daemon",
        || {
            while let Some(ev) = backend.try_recv() {
                match ev {
                    BackendEvent::Connected(connected) => {
                        if connected {
                            state.daemon_connected = true;
                        } else {
                            state.on_daemon_disconnected();
                        }
                    }
                    BackendEvent::SessionsReplaced(sessions) => {
                        let (_, alerts) = state.reconcile_sessions_with_alerts(sessions);
                        emitted_alerts.extend(alerts);
                    }
                    BackendEvent::DaemonEvent(daemon_ev) => {
                        let (_, alert) = state.apply_event_with_alert(&daemon_ev);
                        if let Some(alert) = alert {
                            emitted_alerts.push(alert);
                        }
                    }
                    _ => {}
                }
            }
            let done_ready = state
                .session_by_id(&sub_done_id)
                .is_some_and(|s| s.status.state == AgentState::Done);
            let blocked_ready = state
                .session_by_id(&sub_blocked_id)
                .is_some_and(|s| s.status.state == AgentState::Blocked);
            async move { (state.daemon_connected && done_ready && blocked_ready).then_some(()) }
        },
    )
    .await
    .expect("subagents transitioned via real OSC 7501");

    // 2. Verify global roster includes both background subagents under Space 1's parent,
    //    status filters match them, and jump resolves background subagents to MountInWorkspace!
    let roster = collect_global_agents(&state, &state.attention);
    assert_eq!(roster.len(), 3);
    assert!(roster.iter().any(|e| {
        e.session_id == sub_blocked_id
            && e.is_subagent
            && e.matches_filter(AgentStatusFilter::NeedsReply)
    }));
    assert_eq!(
        resolve_agent_jump(&sub_done_id, &state),
        Some(AgentJumpTarget::MountInWorkspace {
            session_id: sub_done_id.clone()
        })
    );
    assert_eq!(
        resolve_agent_jump(&parent_id, &state),
        Some(AgentJumpTarget::FocusPane {
            space_id: state.layout.spaces[0].id.clone(),
            space_index: 0,
            tab_index: 0,
            pane_id: pane1,
            session_id: parent_id.clone(),
        })
    );
    assert_eq!(
        state.attention.unread_reason(&sub_blocked_id),
        Some(UnreadReason::NeedsReply)
    );

    // 3. Mark sub-done read, then simulate disconnect + reconnect with a fresh live `session.list`
    //    snapshot from the real daemon -> MUST produce 0 duplicate alerts and MUST keep sub-done read!
    state.mark_session_read(&sub_done_id);
    assert!(!state.attention.is_unread(&sub_done_id));

    let mut verify_rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc for reconnect replay");
    let fresh_snapshot = verify_rpc
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .expect("live session.list")
        .sessions;
    drop(verify_rpc);

    let alerts_before_reconnect = emitted_alerts.len();
    state.on_daemon_disconnected();
    state.daemon_connected = true;
    let (_cleared, replay_alerts) = state.reconcile_sessions_with_alerts(fresh_snapshot);
    emitted_alerts.extend(replay_alerts);

    assert_eq!(
        emitted_alerts.len(),
        alerts_before_reconnect,
        "reconnect replay of live daemon session.list must emit 0 duplicate alerts"
    );
    assert!(
        !state.attention.is_unread(&sub_done_id),
        "read subagent must stay read after reconnect snapshot"
    );
    assert_eq!(
        state.attention.unread_reason(&sub_blocked_id),
        Some(UnreadReason::NeedsReply)
    );

    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_launch_starts_the_lead_in_a_pane_and_workers_under_it() {
    use wells_app::backend::{FolderLaunch, LaunchDestination};
    use wells_app::workflow_launch::{LaunchExtras, WorkerLaunch};

    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let cwd = sandbox.root_dir().join("project");
    fs::create_dir(&cwd).expect("create folder");
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: Default::default(),
        remote: None,
    });
    wait_for_launcher_event(&backend, "daemon connection", |event| {
        matches!(event, BackendEvent::Connected(true)).then_some(())
    })
    .await;
    let sleep = || vec!["/bin/sleep".to_owned(), "30".to_owned()];
    let worker = WorkerLaunch {
        name: Some("reviewer".to_owned()),
        command: sleep(),
        cwd: cwd.to_str().unwrap().to_owned(),
        agent_kind: AgentKind::Shell,
        labels: [("wells.workflow".to_owned(), "demo".to_owned())].into(),
        task_summary: Some("Review".to_owned()),
        worktree_path: None,
    };
    assert!(backend.send(BackendCommand::LaunchIntoPane {
        pane_id: PaneId(9),
        request: FolderLaunch {
            cwd: cwd.to_str().unwrap().into(),
            destination: LaunchDestination::NewTeam("demo-team".into()),
            name: Some("lead".into()),
            command: sleep(),
            agent_kind: None,
            extras: Some(Box::new(LaunchExtras {
                labels: [("wells.workflow".to_owned(), "demo".to_owned())].into(),
                task_summary: Some("Lead".to_owned()),
                worktree_path: None,
                workers: vec![worker],
            })),
        },
        cols: 80,
        rows: 24,
    }));
    let lead = wait_for_launcher_event(&backend, "lead spawned", |event| {
        if let BackendEvent::PaneSpawned {
            pane_id: PaneId(9),
            session,
        } = event
        {
            return Some(session);
        }
        None
    })
    .await;
    assert_eq!(lead.meta.role, TeamRole::Lead);
    assert_eq!(
        lead.labels.get("wells.workflow").map(String::as_str),
        Some("demo")
    );
    wait_for_launcher_event(&backend, "workers banner", |event| {
        matches!(event, BackendEvent::Banner(text) if text.starts_with("Started 1 worker"))
            .then_some(())
    })
    .await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    let sessions = rpc
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
        .expect("list")
        .sessions;
    let reviewer = sessions
        .iter()
        .find(|s| s.name.as_deref() == Some("reviewer"))
        .expect("worker spawned");
    assert_eq!(reviewer.meta.parent_session_id.as_ref(), Some(&lead.id));
    assert_eq!(reviewer.meta.team_id, lead.meta.team_id);
    assert_eq!(reviewer.meta.role, TeamRole::Worker);
    let store = TeamStore::open(&paths).expect("store");
    let team = store
        .load(lead.meta.team_id.as_deref().expect("team"))
        .unwrap()
        .expect("team record");
    assert_eq!(team.member_session_ids.len(), 2);
    for id in [&lead.id, &reviewer.id] {
        let _ = rpc
            .session_kill(&SessionKillParams {
                target: id.to_string(),
                grace_ms: Some(100),
                force: true,
            })
            .await;
    }
    drop(backend);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attaching_a_removed_session_reports_it_missing() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server_task = start_sandbox_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect rpc");
    let id = rpc
        .session_spawn(&SessionSpawnParams {
            command: vec!["/bin/sh".into(), "-c".into(), "exit 0".into()],
            ..Default::default()
        })
        .await
        .expect("spawn")
        .session
        .id;
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
        remote: None,
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen = false;
    wait_for(
        &backend,
        &mut state,
        &mut grid,
        &mut seen,
        "exited session listed",
        |state, _, _| state.sessions.iter().any(|s| s.process.is_exited()),
    )
    .await;
    rpc.session_remove(&SessionRemoveParams {
        target: id.as_str().to_owned(),
        force: false,
    })
    .await
    .expect("remove exited session");
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: id.as_str().to_owned(),
    }));
    let mut events = Vec::new();
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "removal and failed attach",
        || {
            events.extend(drain_into_state(&backend, &mut state, &mut grid, &mut seen));
            let removed = events.iter().any(|ev| {
                matches!(ev, BackendEvent::DaemonEvent(ev)
                    if matches!(ev.as_ref(), DaemonEvent::SessionRemoved { .. }))
            });
            let missing = events.iter().any(|ev| {
                matches!(
                    ev,
                    BackendEvent::AttachFailed {
                        session_missing: true,
                        ..
                    }
                )
            });
            async move { (removed && missing).then_some(()) }
        },
    )
    .await
    .expect("missing session reported");

    drop(backend);
    drop(rpc);
    stop_sandbox_daemon(&paths, server_task).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wells_app::{
    AppBackend, AppBackendConfig, AppState, BackendCommand, BackendEvent, TerminalGrid,
};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    pid_path_for_socket,
};
use wells_protocol::{AgentState, SessionListParams};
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
            BackendEvent::PaneSnapshot { pane, bytes, .. } if *pane == 0 => {
                *seen_snapshot = true;
                grid.reset();
                grid.feed(bytes);
            }
            BackendEvent::PaneOutput { pane, bytes, .. } if *pane == 0 => {
                grid.feed(bytes);
            }
            BackendEvent::Banner(message) | BackendEvent::AttachFailed { message, .. } => {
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
        pane: 0,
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
        pane: 0,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_queued_while_daemon_is_down_runs_after_reconnect() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::new(),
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
        pane: 0,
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
        pane: 0,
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
        pane: 0,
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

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
            _ => {}
        }
        events.push(ev);
    }
    events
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
    });
    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    // 1. Wait for initial daemon connection.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !state.daemon_connected {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        assert!(Instant::now() < deadline, "timed out waiting for connect");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 2. Spawn interactive_echo via BackendCommand::Spawn and wait until OSC 7501 `blocked`
    //    ranks it #1 in AppState.
    assert!(backend.send(BackendCommand::Spawn {
        name: Some("gpui-echo".into()),
        command: vec![echo_script.to_string_lossy().into_owned()],
    }));

    let deadline = Instant::now() + Duration::from_secs(5);
    let echo_id = loop {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        if let Some(top) = state.sessions.first()
            && top.name.as_deref() == Some("gpui-echo")
            && top.status.state == AgentState::Blocked
        {
            break top.id.as_str().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for blocked gpui-echo session; sessions={:?}",
            state.sessions
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    // 3. Attach pane 0 and verify snapshot contains READY.
    assert!(backend.send(BackendCommand::AttachPane {
        pane: 0,
        target: echo_id.clone(),
    }));

    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen_snapshot || !grid.plain_text().contains("READY") {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for READY in pane snapshot; text={:?}",
            grid.plain_text()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 4. Send raw input bytes and verify live PaneOutput renders ECHO:hello-gpui in TerminalGrid.
    assert!(backend.send(BackendCommand::SendRawInput {
        pane: 0,
        bytes: b"hello-gpui\r".to_vec(),
    }));

    let deadline = Instant::now() + Duration::from_secs(5);
    while !grid.plain_text().contains("ECHO:hello-gpui") {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ECHO:hello-gpui; text={:?}",
            grid.plain_text()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 5. Dropping AppBackend MUST NOT kill the daemon or the running interactive_echo session!
    drop(backend);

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
    });

    let mut state = AppState::default();
    let mut grid = TerminalGrid::default();
    let mut seen_snapshot = false;

    let deadline = Instant::now() + Duration::from_secs(5);
    while !state.daemon_connected {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for initial connection"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 2. Shut down daemon #1 and confirm AppBackend reports Connected(false).
    stop_sandbox_daemon(&paths, server_task_1).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    while state.daemon_connected {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for disconnect notification"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!state.daemon_connected);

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
    })
    .await
    .expect("spawn session on daemon #2");
    drop(rpc);

    // 4. Verify AppBackend automatically reconnects (Connected(true)) and resyncs sessions.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        drain_into_state(&backend, &mut state, &mut grid, &mut seen_snapshot);
        if state.daemon_connected
            && state
                .sessions
                .iter()
                .any(|s| s.name.as_deref() == Some("post-restart"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for reconnect + resync; connected={}, sessions={:?}",
            state.daemon_connected,
            state.sessions
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    drop(backend);
    stop_sandbox_daemon(&paths, server_task_2).await;
    sandbox.assert_no_leaks().expect("zero process leaks");
}

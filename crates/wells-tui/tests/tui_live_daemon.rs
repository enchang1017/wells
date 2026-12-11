use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    pid_path_for_socket,
};
use wells_protocol::{AgentState, DaemonEvent, SessionReportParams, SessionSpawnParams};
use wells_test_harness::{TestSandbox, wait_until};
use wells_tui::{Action, DashboardController, render};

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn render_screen(controller: &DashboardController) -> String {
    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).expect("create TestBackend");
    terminal
        .draw(|frame| render(frame, controller.state()))
        .expect("draw dashboard frame");
    let buf = terminal.backend().buffer();
    let mut rows = Vec::with_capacity(32);
    for y in 0..32 {
        let mut row = String::with_capacity(120);
        for x in 0..120 {
            row.push_str(buf[(x, y)].symbol());
        }
        rows.push(row);
    }
    rows.join("\n")
}

#[tokio::test]
async fn dashboard_controller_tracks_live_osc7501_priority_and_quick_reply() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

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
    let server_task = tokio::spawn(async move { server.run().await });

    // Connect headless DashboardController before spawning sessions so all live events stream in.
    let mut controller = DashboardController::connect(&paths)
        .await
        .expect("connect DashboardController");
    controller.sync_initial().await.expect("initial sync");
    assert!(controller.state().sessions().is_empty());

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect auxiliary DaemonClient");

    // 1. Spawn a background working sleeper first.
    let sleeper = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("bg-sleeper".into()),
            command: vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn sleeper");
    let sleeper_id = sleeper.session.id.clone();

    rpc.session_report(&SessionReportParams {
        target: sleeper_id.as_str().to_owned(),
        state: AgentState::Working,
        app: Some("worker".into()),
        message: Some("Crunching numbers".into()),
        ..Default::default()
    })
    .await
    .expect("report sleeper working");

    // 2. Spawn an interactive_echo mock agent that emits OSC 7501 `blocked` + `READY`.
    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("tui-echo")
        .expect("write interactive_echo mock agent");

    let echo = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("echo-agent".into()),
            command: vec![echo_script.to_string_lossy().into_owned()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn interactive_echo");
    let echo_id = echo.session.id.clone();

    // 3. Drive live DaemonEvent synchronization until echo-agent is `blocked` at index 0
    //    and sleeper is `working` at index 1.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = controller.state().sessions().len() == 2
            && controller.state().sessions()[0].id == echo_id
            && controller.state().sessions()[0].status.state == AgentState::Blocked
            && controller.state().sessions()[1].id == sleeper_id
            && controller.state().sessions()[1].status.state == AgentState::Working;
        if ready {
            break;
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for live OSC 7501 blocked event");
        let ev = tokio::time::timeout(remaining, controller.apply_next_event())
            .await
            .expect("event receive timeout")
            .expect("event stream ok");
        assert!(ev.is_some(), "daemon event stream closed unexpectedly");
    }

    // Selection stayed stably on `bg-sleeper` while `echo-agent` jumped to index 0;
    // move selection up to `echo-agent` and wait for `READY` in the terminal preview.
    assert_eq!(controller.state().selected_id(), Some(&sleeper_id));
    controller.state_mut().select_prev();
    assert_eq!(controller.state().selected_id(), Some(&echo_id));

    let preview_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        controller
            .refresh_selected_preview()
            .await
            .expect("refresh preview");
        if controller.state().preview_content().contains("READY") {
            break;
        }
        assert!(
            Instant::now() < preview_deadline,
            "timed out waiting for READY in preview; got: {:?}",
            controller.state().preview_content()
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 4. Render cleanly via TestBackend and verify Attention Inbox order + preview.
    let screen = render_screen(&controller);
    assert!(screen.contains("blocked:1"));
    assert!(screen.contains("working:1"));
    assert!(screen.contains("total:2"));
    assert!(screen.contains("READY"));
    let pos_echo = screen.find("echo-agent").expect("echo-agent rendered");
    let pos_sleeper = screen.find("bg-sleeper").expect("bg-sleeper rendered");
    assert!(
        pos_echo < pos_sleeper,
        "blocked echo-agent must render above working bg-sleeper"
    );

    // 5. Send quick reply `from-tui` and verify preview updates to contain `ECHO:from-tui`.
    let quit = controller
        .execute_action(Action::SendReply {
            target: echo_id.clone(),
            text: "from-tui".into(),
        })
        .await
        .expect("send quick reply");
    assert!(!quit);

    let echo_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        controller
            .refresh_selected_preview()
            .await
            .expect("refresh preview after send");
        if controller
            .state()
            .preview_content()
            .contains("ECHO:from-tui")
        {
            break;
        }
        assert!(
            Instant::now() < echo_deadline,
            "timed out waiting for ECHO:from-tui; got: {:?}",
            controller.state().preview_content()
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 6. Send `quit` -> wait for SessionExited event -> verify echo-agent drops below sleeper.
    controller
        .execute_action(Action::SendReply {
            target: echo_id.clone(),
            text: "quit".into(),
        })
        .await
        .expect("send quit reply");

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = exit_deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for SessionExited event");
        let ev = tokio::time::timeout(remaining, controller.apply_next_event())
            .await
            .expect("exit event timeout")
            .expect("exit event ok")
            .expect("event stream still open");
        if matches!(
            ev,
            DaemonEvent::SessionExited { ref session_id, .. } if session_id == &echo_id
        ) {
            break;
        }
    }

    assert_eq!(controller.state().sessions()[0].id, sleeper_id);
    assert_eq!(controller.state().sessions()[1].id, echo_id);
    assert!(controller.state().sessions()[1].process.is_exited());

    // 7. Remove exited echo-agent cleanly via Action::RemoveSession.
    controller
        .execute_action(Action::RemoveSession {
            target: echo_id.clone(),
            force: false,
        })
        .await
        .expect("remove exited session");

    assert_eq!(controller.state().sessions().len(), 1);
    assert_eq!(controller.state().sessions()[0].id, sleeper_id);
    assert_eq!(controller.state().selected_id(), Some(&sleeper_id));

    // 8. Tear down controller & daemon cleanly and verify zero leaks.
    drop(controller);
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

    sandbox.assert_no_leaks().expect("zero process leaks");
}

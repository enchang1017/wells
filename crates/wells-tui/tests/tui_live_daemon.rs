use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    TeamStore, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, AgentState, DaemonEvent, SessionReportParams, SessionSpawnParams, TeamRole,
};
use wells_test_harness::{TestSandbox, wait_until};
use wells_tui::{Action, DashboardController, TreeRow, render};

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

#[tokio::test]
async fn dashboard_controller_team_tree_quick_reply_inspector_and_history_revive() {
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

    let mut controller = DashboardController::connect(&paths)
        .await
        .expect("connect DashboardController");
    controller.sync_initial().await.expect("initial sync");

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect auxiliary DaemonClient");

    let team_store = TeamStore::open(&paths).expect("open TeamStore");
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let team = team_store
        .create_team("Alpha Squad", &cwd, None, Some("F19 live test".into()))
        .expect("create persisted team");

    // 1. Spawn a Team Lead (agy) and a Team Worker (codex) running interactive_echo.
    let lead = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("alpha-lead".into()),
            command: vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            cwd: Some(cwd.clone()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            agent_kind: Some(AgentKind::Agy),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Lead),
            ..Default::default()
        })
        .await
        .expect("spawn team lead");
    let lead_id = lead.session.id.clone();
    team_store
        .add_member(&team.team_id, lead_id.clone(), true)
        .expect("register lead in TeamStore");

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("team-worker-echo")
        .expect("write interactive_echo mock agent");

    let worker = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("alpha-worker".into()),
            command: vec![echo_script.to_string_lossy().into_owned()],
            cwd: Some(cwd.clone()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            agent_kind: Some(AgentKind::Codex),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Worker),
            parent_session_id: Some(lead_id.clone()),
            ..Default::default()
        })
        .await
        .expect("spawn team worker");
    let worker_id = worker.session.id.clone();
    team_store
        .add_member(&team.team_id, worker_id.clone(), false)
        .expect("register worker in TeamStore");

    // 2. Report Needs You with suggested choices on the worker.
    rpc.session_report(&SessionReportParams {
        target: worker_id.as_str().to_owned(),
        state: AgentState::Blocked,
        app: Some("codex".into()),
        message: Some("Approve deploy?".into()),
        choices: vec!["approve-now".into(), "skip".into()],
        ..Default::default()
    })
    .await
    .expect("report worker Needs You with choices");

    // 3. Synchronize live events until Team Tree has Header -> Lead -> Worker (Blocked).
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let worker_blocked = controller
            .state()
            .session_by_id(&worker_id)
            .is_some_and(|s| {
                s.status.state == AgentState::Blocked
                    && s.status
                        .attention
                        .as_ref()
                        .is_some_and(|a| a.choices == vec!["approve-now", "skip"])
            });
        if controller.state().sessions().len() == 2 && worker_blocked {
            break;
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for team sessions & Needs You");
        let ev = tokio::time::timeout(remaining, controller.apply_next_event())
            .await
            .expect("event timeout")
            .expect("event ok");
        assert!(ev.is_some());
    }

    // Verify Team Tree ordering: TeamHeader -> LEAD -> indented Worker.
    let rows = controller.state().tree_rows();
    assert_eq!(rows.len(), 3);
    assert!(matches!(
        &rows[0],
        TreeRow::TeamHeader {
            team_name,
            needs_you_count: 1,
            ..
        } if team_name == "Alpha Squad"
    ));
    assert!(matches!(
        &rows[1],
        TreeRow::Session {
            session_id,
            is_lead: true,
            ..
        } if session_id == &lead_id
    ));
    assert!(matches!(
        &rows[2],
        TreeRow::Session {
            session_id,
            is_lead: false,
            depth: 1,
            ..
        } if session_id == &worker_id
    ));

    // Toggle Agent Inspector on, wait for background git update, and render frame.
    controller.state_mut().set_inspector_open(true);
    controller.refresh_selected_inspector();
    let _ = tokio::time::timeout(Duration::from_secs(2), controller.recv_background_update()).await;
    let screen = render_screen(&controller);
    assert!(screen.contains("TEAM: Alpha Squad"));
    assert!(screen.contains("NEEDS YOU (1)"));
    assert!(screen.contains("[1:approve-now]"));
    assert!(screen.contains("Agent Inspector (i)"));

    // 4. Press 'r' (targets Needs You worker automatically) then '1' to pick choice #1 -> QuickReply!
    assert_eq!(
        controller
            .state_mut()
            .handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
        Action::None
    );
    let reply_action = controller
        .state_mut()
        .handle_key_event(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    assert_eq!(
        reply_action,
        Action::QuickReply {
            target: worker_id.clone(),
            text: "approve-now".into(),
        }
    );
    controller
        .execute_action(reply_action)
        .await
        .expect("execute session.quick_reply");

    // Verify Needs You cleared on the worker and PTY echoed `ECHO:approve-now`.
    assert!(
        controller.state().needs_you_sessions().is_empty(),
        "quick_reply must clear Needs You attention"
    );
    assert_eq!(
        controller
            .state()
            .session_by_id(&worker_id)
            .expect("worker")
            .status
            .state,
        AgentState::Working
    );

    let echo_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        controller
            .refresh_selected_preview()
            .await
            .expect("refresh preview");
        if controller
            .state()
            .preview_content()
            .contains("ECHO:approve-now")
        {
            break;
        }
        assert!(
            Instant::now() < echo_deadline,
            "timed out waiting for ECHO:approve-now; got: {:?}",
            controller.state().preview_content()
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 5. Terminate worker cleanly so it exits and persists in history, then revive via History overlay!
    controller
        .execute_action(Action::KillSession(worker_id.clone()))
        .await
        .expect("kill worker");
    assert!(
        controller
            .state()
            .session_by_id(&worker_id)
            .expect("exited worker")
            .process
            .is_exited()
    );

    // Wait briefly until SessionStore persists the exited worker record on disk.
    let load_action = controller
        .state_mut()
        .handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
    assert_eq!(load_action, Action::LoadHistory);
    controller
        .execute_action(load_action)
        .await
        .expect("load history");
    assert!(
        controller
            .state()
            .history_sessions()
            .iter()
            .any(|r| r.id == worker_id),
        "exited worker must appear in SessionStore history"
    );
    assert!(
        controller
            .state()
            .history_teams()
            .iter()
            .any(|t| t.team_id == team.team_id),
        "persisted team must appear in TeamStore history"
    );

    // Filter history for "alpha-worker" and press Enter to revive via live daemon!
    for ch in "alpha-worker".chars() {
        controller
            .state_mut()
            .handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let revive_action = controller
        .state_mut()
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(revive_action, Action::ReviveSession(worker_id.clone()));

    controller
        .execute_action(revive_action)
        .await
        .expect("revive exited worker from history");

    let revived_id = controller
        .state()
        .selected_id()
        .expect("selected revived worker")
        .clone();
    assert_ne!(revived_id, worker_id, "revived session gets a fresh ID");
    let revived_session = controller
        .state()
        .session_by_id(&revived_id)
        .expect("revived session present");
    assert!(revived_session.process.is_running());
    assert_eq!(revived_session.name.as_deref(), Some("alpha-worker"));
    assert_eq!(
        revived_session.meta.team_id.as_deref(),
        Some(team.team_id.as_str())
    );
    assert!(
        controller
            .state()
            .banner()
            .is_some_and(|b| b.contains("Revived alpha-worker"))
    );

    // Confirm TeamStore was updated with the revived worker ID.
    let updated_team = team_store
        .load(&team.team_id)
        .expect("load updated team")
        .expect("team exists");
    assert!(updated_team.member_session_ids.contains(&revived_id));
    assert!(!updated_team.member_session_ids.contains(&worker_id));

    // 6. Kill both members and test full Team Revive (`Action::ReviveTeam`)!
    controller
        .execute_action(Action::KillSession(lead_id.clone()))
        .await
        .expect("kill lead");
    controller
        .execute_action(Action::KillSession(revived_id.clone()))
        .await
        .expect("kill revived worker");

    controller
        .execute_action(Action::ReviveTeam(team.team_id.clone()))
        .await
        .expect("revive entire team");

    let post_team = team_store
        .load(&team.team_id)
        .expect("load revived team")
        .expect("team exists");
    let new_lead_id = post_team.lead_session_id.expect("team lead revived");
    assert_ne!(new_lead_id, lead_id);
    assert_eq!(post_team.member_session_ids.len(), 2);
    let new_worker_id = post_team
        .member_session_ids
        .iter()
        .find(|id| *id != &new_lead_id)
        .expect("team worker revived")
        .clone();
    assert_ne!(new_worker_id, revived_id);
    assert_eq!(
        controller
            .state()
            .session_by_id(&new_worker_id)
            .expect("new worker live")
            .meta
            .parent_session_id
            .as_ref(),
        Some(&new_lead_id),
        "revived worker parent_session_id must remap to newly revived lead"
    );

    // 7. Tear down cleanly and assert zero leaks.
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

use std::time::Duration;

use wells_app::{AppBackend, AppBackendConfig, BackendCommand, BackendEvent, PaneId};
use wells_core::{
    CoreError, DaemonClient, DaemonServer, RuntimePaths, TeamStore, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, SessionAdoptParams, SessionId, SessionSpawnParams, TeamRole, error_code,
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

async fn receive<T>(
    backend: &AppBackend,
    description: &'static str,
    mut select: impl FnMut(BackendEvent) -> Option<T>,
) -> T {
    wait_until(
        Duration::from_secs(4),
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

async fn spawn(
    client: &mut DaemonClient,
    cwd: &str,
    name: &str,
    command: Vec<String>,
) -> wells_protocol::SessionInfo {
    client
        .session_spawn(&SessionSpawnParams {
            name: Some(name.to_owned()),
            command,
            cwd: Some(cwd.to_owned()),
            agent_kind: Some(AgentKind::Shell),
            ..Default::default()
        })
        .await
        .expect("spawn PTY session")
        .session
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopts_existing_sessions_atomically_without_replacing_the_live_pty() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let server = DaemonServer::bind(paths.clone())
        .await
        .expect("bind daemon");
    let server_task = tokio::spawn(async move { server.run().await });
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let store = TeamStore::open(&paths).expect("open TeamStore");
    let alpha = store
        .create_team("Alpha", &cwd, None, None)
        .expect("create existing team");

    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    let lead = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("alpha-lead".into()),
            command: vec!["/bin/sleep".into(), "30".into()],
            cwd: Some(cwd.clone()),
            team_id: Some(alpha.team_id.clone()),
            team_name: Some(alpha.name.clone()),
            role: Some(TeamRole::Lead),
            ..Default::default()
        })
        .await
        .expect("spawn team lead")
        .session;
    store
        .add_member(&alpha.team_id, lead.id.clone(), true)
        .expect("persist lead");

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("adopt-preserves-pty")
        .expect("write echo fixture");
    let worker = spawn(
        &mut rpc,
        &cwd,
        "standalone-worker",
        vec![echo_script.to_string_lossy().into_owned()],
    )
    .await;
    let worker_pid = worker.process.pid().expect("running child PID");
    let concurrent_one = spawn(
        &mut rpc,
        &cwd,
        "concurrent-one",
        vec!["/bin/sleep".into(), "30".into()],
    )
    .await;
    let concurrent_two = spawn(
        &mut rpc,
        &cwd,
        "concurrent-two",
        vec!["/bin/sleep".into(), "30".into()],
    )
    .await;
    let newly_created = spawn(
        &mut rpc,
        &cwd,
        "new-team-lead",
        vec!["/bin/sleep".into(), "30".into()],
    )
    .await;
    drop(rpc);

    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: Default::default(),
        remote: None,
    });
    receive(&backend, "backend connects", |event| {
        matches!(event, BackendEvent::Connected(true)).then_some(())
    })
    .await;
    assert!(backend.send(BackendCommand::AttachPane {
        pane_id: PaneId(1),
        target: worker.id.to_string(),
    }));
    receive(&backend, "worker PTY attached", |event| {
        matches!(event,
            BackendEvent::PaneSnapshot { pane_id: PaneId(1), session_id, .. }
            if session_id == worker.id
        )
        .then_some(())
    })
    .await;
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: b"before-adopt\r".to_vec(),
    }));
    receive(&backend, "echo before adoption", |event| match event {
        BackendEvent::PaneOutput {
            pane_id: PaneId(1),
            bytes,
            ..
        } if String::from_utf8_lossy(&bytes).contains("ECHO:before-adopt") => Some(()),
        _ => None,
    })
    .await;

    assert!(backend.send(BackendCommand::AdoptSession {
        session_id: worker.id.to_string(),
        team: alpha.team_id.clone(),
        create_team: false,
    }));
    let adopted = receive(&backend, "existing session adoption", |event| match event {
        BackendEvent::SessionAdopted(session) if session.id == worker.id => Some(session),
        _ => None,
    })
    .await;
    assert_eq!(adopted.process.pid(), Some(worker_pid));
    assert_eq!(adopted.meta.role, TeamRole::Worker);
    assert_eq!(adopted.meta.parent_session_id.as_ref(), Some(&lead.id));
    let after_join = store.load(&alpha.team_id).unwrap().unwrap();
    assert_eq!(after_join.lead_session_id.as_ref(), Some(&lead.id));
    assert!(after_join.member_session_ids.contains(&worker.id));

    let mut validation_client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect to verify exact stable IDs");
    let name_lookup = validation_client
        .session_adopt(&SessionAdoptParams {
            session_id: SessionId::new("standalone-worker"),
            team: alpha.team_id.clone(),
            create_team: false,
        })
        .await
        .expect_err("session names must not be accepted as adoption targets");
    assert!(
        matches!(name_lookup, CoreError::RpcError(ref error) if error.code == error_code::SESSION_NOT_FOUND)
    );
    let stale_id = validation_client
        .session_adopt(&SessionAdoptParams {
            session_id: SessionId::new("stale-unknown-id"),
            team: alpha.team_id.clone(),
            create_team: false,
        })
        .await
        .expect_err("stale session ID must be rejected");
    assert!(
        matches!(stale_id, CoreError::RpcError(ref error) if error.code == error_code::SESSION_NOT_FOUND)
    );
    drop(validation_client);

    // The original attached pane still writes to and receives output from the same process.
    assert!(backend.send(BackendCommand::SendRawInput {
        pane_id: PaneId(1),
        bytes: b"after-adopt\r".to_vec(),
    }));
    receive(
        &backend,
        "existing attached PTY continues after adoption",
        |event| match event {
            BackendEvent::PaneOutput {
                pane_id: PaneId(1),
                bytes,
                ..
            } if String::from_utf8_lossy(&bytes).contains("ECHO:after-adopt") => Some(()),
            _ => None,
        },
    )
    .await;

    assert!(backend.send(BackendCommand::AdoptSession {
        session_id: worker.id.to_string(),
        team: alpha.team_id.clone(),
        create_team: false,
    }));
    let failure = receive(
        &backend,
        "duplicate adoption rejected",
        |event| match event {
            BackendEvent::AdoptSessionFailed {
                session_id,
                message,
            } if session_id == worker.id.as_str() => Some(message),
            _ => None,
        },
    )
    .await;
    assert!(!failure.is_empty());

    // Two actual concurrent clients join the same record; neither membership update is lost.
    let sock_a = paths.socket_path.clone();
    let sock_b = paths.socket_path.clone();
    let id_a = concurrent_one.id.clone();
    let id_b = concurrent_two.id.clone();
    let team_a = alpha.team_id.clone();
    let team_b = alpha.team_id.clone();
    let (joined_a, joined_b) = tokio::join!(
        async move {
            let mut client = DaemonClient::connect(&sock_a).await.unwrap();
            client
                .session_adopt(&SessionAdoptParams {
                    session_id: id_a,
                    team: team_a,
                    create_team: false,
                })
                .await
        },
        async move {
            let mut client = DaemonClient::connect(&sock_b).await.unwrap();
            client
                .session_adopt(&SessionAdoptParams {
                    session_id: id_b,
                    team: team_b,
                    create_team: false,
                })
                .await
        }
    );
    assert!(joined_a.is_ok(), "first concurrent adopt: {joined_a:?}");
    assert!(joined_b.is_ok(), "second concurrent adopt: {joined_b:?}");
    let after_concurrent = store.load(&alpha.team_id).unwrap().unwrap();
    assert_eq!(after_concurrent.lead_session_id.as_ref(), Some(&lead.id));
    assert!(
        after_concurrent
            .member_session_ids
            .contains(&concurrent_one.id)
    );
    assert!(
        after_concurrent
            .member_session_ids
            .contains(&concurrent_two.id)
    );

    assert!(backend.send(BackendCommand::AdoptSession {
        session_id: newly_created.id.to_string(),
        team: "Fresh Team".into(),
        create_team: true,
    }));
    let new_lead = receive(
        &backend,
        "new team created from existing session",
        |event| match event {
            BackendEvent::SessionAdopted(session) if session.id == newly_created.id => {
                Some(session)
            }
            _ => None,
        },
    )
    .await;
    assert_eq!(new_lead.meta.role, TeamRole::Lead);
    assert!(new_lead.meta.parent_session_id.is_none());
    let fresh_id = new_lead.meta.team_id.as_deref().expect("new team ID");
    let fresh = store.load(fresh_id).unwrap().unwrap();
    assert_eq!(fresh.lead_session_id.as_ref(), Some(&newly_created.id));
    assert_eq!(fresh.member_session_ids, [newly_created.id]);

    drop(backend);
    let mut shutdown = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect for shutdown");
    shutdown.shutdown(true).await.expect("shutdown daemon");
    drop(shutdown);
    tokio::time::timeout(Duration::from_secs(4), server_task)
        .await
        .expect("daemon shutdown timeout")
        .expect("join daemon task")
        .expect("daemon shutdown succeeds");
    sandbox
        .assert_no_leaks()
        .expect("zero child processes and temp files");
}

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use wells_core::{
    AttachEvent, DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier,
    RuntimePaths, pid_path_for_socket,
};
use wells_protocol::{AgentState, SessionAttachParams, SessionReportParams, SessionSpawnParams};
use wells_test_harness::{MockAgentFactory, OscStep, OscTerminator, TestSandbox, wait_until};

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

#[tokio::test]
async fn daemon_dispatches_cooldown_and_attach_suppressed_notifications() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let notifier = Arc::new(MockNotifier::new());
    let notifier_dyn: Arc<dyn Notifier> = notifier.clone();

    let config = NotificationConfig {
        enabled: true,
        notify_on_done: false,
        cooldown: Duration::from_millis(250),
    };

    let server = DaemonServer::bind_with_notifier(paths.clone(), config, notifier_dyn)
        .await
        .expect("bind DaemonServer with MockNotifier");
    let sessions = server.sessions();
    let server_task = tokio::spawn(async move { server.run().await });

    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient");

    let spawned = client
        .session_spawn(&SessionSpawnParams {
            name: Some("worker-1".into()),
            command: vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn session");
    let session_id = spawned.session.id.clone();

    // 1. Report `working` -> 0 notifications.
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Working,
            app: Some("claude".into()),
            message: Some("Analyzing codebase".into()),
            ..Default::default()
        })
        .await
        .expect("report working");

    // 2. Report `blocked` -> 1 notification with expected fields.
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Blocked,
            app: Some("claude".into()),
            message: Some("Approve rm -rf?".into()),
            ..Default::default()
        })
        .await
        .expect("report blocked");

    let first = wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "first blocked notification",
        || {
            let list = notifier.notifications();
            async move { (list.len() == 1).then_some(list) }
        },
    )
    .await
    .expect("first notification delivered");

    assert_eq!(first[0].session_id, session_id);
    assert_eq!(first[0].session_name.as_deref(), Some("worker-1"));
    assert_eq!(first[0].title, "wells: worker-1");
    assert_eq!(first[0].subtitle, "claude · blocked");
    assert_eq!(first[0].body, "Approve rm -rf?");
    assert_eq!(first[0].state, AgentState::Blocked);

    // 3. Immediate second `blocked` within 250ms cooldown -> suppressed (still 1).
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Blocked,
            app: None,
            message: Some("Duplicate within cooldown".into()),
            ..Default::default()
        })
        .await
        .expect("report duplicate blocked");

    // 4. `done` with notify_on_done=false -> ignored (still 1).
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Done,
            app: None,
            message: Some("Completed".into()),
            ..Default::default()
        })
        .await
        .expect("report done");

    // Wait past the 250ms cooldown window so both events above have settled and cooldown expires.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        notifier.len(),
        1,
        "duplicate blocked and done(disabled) must not emit notifications"
    );

    // 5. Report `error` after cooldown -> 2nd notification!
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Error,
            app: None,
            message: Some("Build failed".into()),
            ..Default::default()
        })
        .await
        .expect("report error");

    let second = wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "second error notification",
        || {
            let list = notifier.notifications();
            async move { (list.len() == 2).then_some(list) }
        },
    )
    .await
    .expect("second notification delivered");

    assert_eq!(second[1].title, "wells: worker-1");
    assert_eq!(second[1].subtitle, "claude · error");
    assert_eq!(second[1].body, "Build failed");
    assert_eq!(second[1].state, AgentState::Error);

    // 6. Attach an interactive client -> wait past cooldown -> `blocked` must be suppressed.
    let attach_conn = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect attach client");
    let mut attached = attach_conn
        .session_attach(&SessionAttachParams {
            target: "worker-1".into(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("attach to session");
    let snapshot = attached
        .next_event()
        .await
        .expect("receive initial attach snapshot");
    assert!(matches!(snapshot, AttachEvent::Snapshot(_)));
    assert_eq!(sessions.attached_client_count_by_id(&session_id), 1);

    tokio::time::sleep(Duration::from_millis(300)).await;

    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Blocked,
            app: None,
            message: Some("Suppressed while attached".into()),
            ..Default::default()
        })
        .await
        .expect("report blocked while attached");

    // Allow the notification listener to process the `blocked` event while the attach
    // connection is still active before dropping it.
    let _ = client.ping().await.expect("ping while attached");
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Detach client and wait deterministically until daemon observes attached_client_count == 0.
    drop(attached);
    wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "attached client count returns to zero after detach",
        || {
            let count = sessions.attached_client_count_by_id(&session_id);
            async move { (count == 0).then_some(()) }
        },
    )
    .await
    .expect("detach observed by daemon");

    assert_eq!(
        notifier.len(),
        2,
        "blocked event emitted while attached must be suppressed"
    );

    // 7. Report `error` after detach -> 3rd notification fires immediately!
    client
        .session_report(&SessionReportParams {
            target: "worker-1".into(),
            state: AgentState::Error,
            app: None,
            message: Some("Attention after detach".into()),
            ..Default::default()
        })
        .await
        .expect("report error after detach");

    let third = wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "third notification after detach",
        || {
            let list = notifier.notifications();
            async move { (list.len() == 3).then_some(list) }
        },
    )
    .await
    .expect("third notification delivered");

    assert_eq!(third[2].title, "wells: worker-1");
    assert_eq!(third[2].subtitle, "claude · error");
    assert_eq!(third[2].body, "Attention after detach");
    assert_eq!(third[2].state, AgentState::Error);

    let shutdown = client.shutdown(true).await.expect("server.shutdown");
    assert!(shutdown.shutting_down);
    drop(client);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("server task join")
        .expect("server clean exit");

    assert!(fs::symlink_metadata(&paths.socket_path).is_err());
    assert!(fs::symlink_metadata(&paths.pid_path).is_err());
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn daemon_notifies_from_osc7501_stream_and_notify_on_done() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let notifier = Arc::new(MockNotifier::new());
    let notifier_dyn: Arc<dyn Notifier> = notifier.clone();

    let factory = MockAgentFactory::new(sandbox.bin_dir());
    let agent_path = factory
        .write_osc_emitter(
            "notify-osc-agent.py",
            &[
                OscStep::new("working")
                    .app("claude")
                    .message("Planning")
                    .terminator(OscTerminator::St),
                OscStep::new("blocked")
                    .app("claude")
                    .message("Approve migration?")
                    .terminator(OscTerminator::St),
                OscStep::new("done")
                    .app("claude")
                    .message("Migration complete")
                    .delay_ms(150)
                    .terminator(OscTerminator::Bel),
            ],
        )
        .expect("create mock OSC 7501 agent");

    let config = NotificationConfig {
        enabled: true,
        notify_on_done: true,
        cooldown: Duration::from_millis(40),
    };

    let server = DaemonServer::bind_with_notifier(paths.clone(), config, notifier_dyn)
        .await
        .expect("bind DaemonServer");
    let server_task = tokio::spawn(async move { server.run().await });

    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient");

    client
        .session_spawn(&SessionSpawnParams {
            name: Some("osc-agent".into()),
            command: vec![agent_path.to_string_lossy().into_owned()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn OSC 7501 mock agent");

    let delivered = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(15),
        "blocked and done notifications from OSC 7501 stream",
        || {
            let list = notifier.notifications();
            async move { (list.len() == 2).then_some(list) }
        },
    )
    .await
    .expect("both OSC 7501 notifications delivered");

    assert_eq!(delivered[0].title, "wells: osc-agent");
    assert_eq!(delivered[0].subtitle, "claude · blocked");
    assert_eq!(delivered[0].body, "Approve migration?");
    assert_eq!(delivered[0].state, AgentState::Blocked);

    assert_eq!(delivered[1].title, "wells: osc-agent");
    assert_eq!(delivered[1].subtitle, "claude · done");
    assert_eq!(delivered[1].body, "Migration complete");
    assert_eq!(delivered[1].state, AgentState::Done);

    let shutdown = client.shutdown(false).await.expect("server.shutdown");
    assert!(shutdown.shutting_down);
    drop(client);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("server task join")
        .expect("server clean exit");

    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn daemon_suppresses_all_notifications_when_disabled() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let notifier = Arc::new(MockNotifier::new());
    let notifier_dyn: Arc<dyn Notifier> = notifier.clone();

    let config = NotificationConfig {
        enabled: false,
        notify_on_done: true,
        cooldown: Duration::ZERO,
    };

    let server = DaemonServer::bind_with_notifier(paths.clone(), config, notifier_dyn)
        .await
        .expect("bind DaemonServer");
    let server_task = tokio::spawn(async move { server.run().await });

    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect DaemonClient");

    client
        .session_spawn(&SessionSpawnParams {
            name: Some("quiet-agent".into()),
            command: vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn session");

    for state in [AgentState::Blocked, AgentState::Error, AgentState::Done] {
        client
            .session_report(&SessionReportParams {
                target: "quiet-agent".into(),
                state,
                app: Some("claude".into()),
                message: Some("Should never fire".into()),
                ..Default::default()
            })
            .await
            .expect("report status");
    }

    // Allow the background listener task to process all queued broadcast events.
    let _ = client.ping().await.expect("ping");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        notifier.is_empty(),
        "disabled notification config must emit zero notifications"
    );

    let shutdown = client.shutdown(true).await.expect("server.shutdown");
    assert!(shutdown.shutting_down);
    drop(client);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("server task join")
        .expect("server clean exit");

    sandbox.assert_no_leaks().expect("zero process leaks");
}

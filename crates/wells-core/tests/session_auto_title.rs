use std::time::Duration;

use wells_core::{DaemonClient, DaemonServer, RuntimePaths, pid_path_for_socket, scan_records};
use wells_protocol::{
    SessionAttachParams, SessionId, SessionKillParams, SessionSendParams, SessionSpawnParams,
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

async fn spawn_cat(client: &mut DaemonClient, name: Option<&str>, cwd: &str) -> SessionId {
    client
        .session_spawn(&SessionSpawnParams {
            name: name.map(str::to_owned),
            command: vec!["/bin/cat".into()],
            cwd: Some(cwd.to_owned()),
            ..Default::default()
        })
        .await
        .expect("spawn cat")
        .session
        .id
}

async fn wait_for_title(paths: &RuntimePaths, id: &SessionId, expected: &str) {
    let state_dir = paths.state_dir.clone();
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "auto title persisted",
        || {
            let title = scan_records(&state_dir)
                .ok()
                .and_then(|scan| scan.records.into_iter().find(|r| &r.id == id))
                .and_then(|record| record.auto_title);
            let ok = title.as_deref() == Some(expected);
            async move { ok.then_some(()) }
        },
    )
    .await
    .expect("auto title");
}

async fn send_line(client: &mut DaemonClient, target: &SessionId, text: &str) {
    client
        .session_send(&SessionSendParams {
            target: target.to_string(),
            text: Some(text.to_owned()),
            no_enter: false,
            keys: Vec::new(),
        })
        .await
        .expect("send");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_persists_first_typed_or_sent_line_as_auto_title_once() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let server = DaemonServer::bind(paths.clone()).await.expect("bind");
    let server_task = tokio::spawn(async move { server.run().await });
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");

    let typed = spawn_cat(&mut client, None, &cwd).await;
    let sent = spawn_cat(&mut client, None, &cwd).await;
    let named = spawn_cat(&mut client, Some("keep-name"), &cwd).await;

    let attach = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect attach");
    let mut attached = attach
        .session_attach(&SessionAttachParams {
            target: typed.to_string(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("attach");
    for chunk in [&b"1\r"[..], b"git sta", b"tux\x7fs\r", b"ls\r"] {
        attached.send_input(chunk).await.expect("type");
    }
    wait_for_title(&paths, &typed, "git status").await;

    send_line(&mut client, &sent, "y").await;
    send_line(&mut client, &sent, "  fix   the login bug  ").await;
    send_line(&mut client, &sent, "second prompt").await;
    wait_for_title(&paths, &sent, "fix the login bug").await;

    send_line(&mut client, &named, "named sessions keep their name").await;
    let records = scan_records(&paths.state_dir).expect("scan").records;
    let named_record = records.iter().find(|r| r.id == named).expect("named");
    assert_eq!(named_record.auto_title, None);
    let typed_record = records.iter().find(|r| r.id == typed).expect("typed");
    assert_eq!(typed_record.auto_title.as_deref(), Some("git status"));

    drop(attached);
    for id in [&typed, &sent, &named] {
        client
            .session_kill(&SessionKillParams {
                target: id.to_string(),
                grace_ms: Some(100),
                force: true,
            })
            .await
            .expect("kill");
    }
    client.shutdown(true).await.expect("shutdown");
    drop(client);
    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("join")
        .expect("clean exit");
    sandbox.assert_no_leaks().expect("zero process leaks");
}

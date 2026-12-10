use std::fs;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinSet;
use wells_core::{CoreError, DaemonClient, DaemonServer, RuntimePaths, pid_path_for_socket};
use wells_protocol::{PROTOCOL_VERSION, error_code, method};
use wells_test_harness::{RawSocketClient, TestSandbox};

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

#[tokio::test]
async fn daemon_handles_20_concurrent_rpc_clients() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

    let server = DaemonServer::bind(paths.clone())
        .await
        .expect("bind DaemonServer");
    let server_task = tokio::spawn(async move { server.run().await });

    let mut clients = JoinSet::new();
    for idx in 0..20_u64 {
        let sock = paths.socket_path.clone();
        clients.spawn(async move {
            let mut client = DaemonClient::connect(&sock)
                .await
                .expect("connect DaemonClient");
            let ping = client.ping().await.expect("server.ping");
            assert!(ping.pong, "client {idx} expected pong=true");
            assert_eq!(ping.protocol_version, PROTOCOL_VERSION);

            let status = client.status().await.expect("server.status");
            assert_eq!(status.pid, std::process::id());
            assert_eq!(status.protocol_version, PROTOCOL_VERSION);
            assert_eq!(status.session_count, 0);
            assert_eq!(status.running_session_count, 0);
            assert_eq!(status.socket_path, sock.to_string_lossy());
        });
    }

    while let Some(res) = clients.join_next().await {
        res.expect("concurrent RPC task must succeed without panic");
    }

    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect for shutdown");
    let shutdown = client.shutdown(false).await.expect("server.shutdown");
    assert!(shutdown.shutting_down);
    drop(client);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server must exit within timeout")
        .expect("server task join")
        .expect("server clean exit");

    assert!(fs::symlink_metadata(&paths.socket_path).is_err());
    assert!(fs::symlink_metadata(&paths.pid_path).is_err());
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn daemon_recovers_from_stale_socket_and_dead_pid_file() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

    // Simulate a stale leftover file at the socket path and a dead PID file.
    fs::write(&paths.socket_path, b"stale-leftover").expect("create stale socket file");
    fs::write(&paths.pid_path, b"999999\n").expect("create dead pid file");

    let server = DaemonServer::bind(paths.clone())
        .await
        .expect("bind must recover from stale socket");
    let server_task = tokio::spawn(async move { server.run().await });

    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect after stale recovery");
    let ping = client.ping().await.expect("ping live recovered daemon");
    assert!(ping.pong);

    let shutdown = client.shutdown(false).await.expect("shutdown");
    assert!(shutdown.shutting_down);
    drop(client);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("join")
        .expect("clean exit");

    assert!(fs::symlink_metadata(&paths.socket_path).is_err());
    assert!(fs::symlink_metadata(&paths.pid_path).is_err());
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn server_shutdown_responds_before_closing_and_rejects_duplicate_bind() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = runtime_paths_for(&sandbox);

    let server = DaemonServer::bind(paths.clone())
        .await
        .expect("bind primary DaemonServer");
    let server_task = tokio::spawn(async move { server.run().await });

    // A second bind on the same live socket must fail with DaemonAlreadyRunning.
    let dup_err = DaemonServer::bind(paths.clone())
        .await
        .err()
        .expect("duplicate bind must fail");
    assert!(
        matches!(dup_err, CoreError::DaemonAlreadyRunning { .. }),
        "expected DaemonAlreadyRunning, got {dup_err:?}"
    );

    // Verify raw NDJSON framing for unknown method and server.shutdown.
    let mut raw = RawSocketClient::wait_and_connect(&paths.socket_path, Duration::from_secs(2))
        .await
        .expect("connect RawSocketClient");

    let unknown_resp = raw
        .rpc_call(1, "unknown.method", json!({}), Duration::from_secs(2))
        .await
        .expect("unknown method error frame");
    assert_eq!(
        unknown_resp["error"]["code"].as_i64(),
        Some(i64::from(error_code::METHOD_NOT_FOUND))
    );

    let shutdown_resp = raw
        .rpc_call(
            2,
            method::SERVER_SHUTDOWN,
            json!({}),
            Duration::from_secs(2),
        )
        .await
        .expect("must receive server.shutdown response before daemon closes");
    assert_eq!(
        shutdown_resp["result"]["shutting_down"].as_bool(),
        Some(true)
    );
    drop(raw);

    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exit timeout")
        .expect("join")
        .expect("clean exit");

    assert!(
        fs::symlink_metadata(&paths.socket_path).is_err(),
        "socket must be removed after server.shutdown"
    );
    assert!(
        fs::symlink_metadata(&paths.pid_path).is_err(),
        "PID file must be removed after server.shutdown"
    );
    sandbox.assert_no_leaks().expect("zero process leaks");
}

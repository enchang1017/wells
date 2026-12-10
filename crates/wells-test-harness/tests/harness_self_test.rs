use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use wells_test_harness::{
    MACOS_SUN_PATH_LIMIT, MockDaemon, OscStep, OscTerminator, PtyTestDriver, RawSocketClient,
    TestSandbox, assert_valid_macos_socket_path, is_process_alive, wait_until,
};

#[test]
fn sandbox_socket_path_respects_macos_104_byte_limit() {
    let sandbox = TestSandbox::new().expect("create sandbox");
    let sock = sandbox.socket_path();
    assert!(
        sock.as_os_str().as_encoded_bytes().len() < MACOS_SUN_PATH_LIMIT,
        "socket path {:?} must fit within macOS 104-byte sun_path limit",
        sock
    );
    assert_valid_macos_socket_path(sock).expect("valid macOS socket path");

    // Verify oversized paths are caught explicitly.
    let too_long = PathBuf::from(format!("/tmp/{}/daemon.sock", "a".repeat(100)));
    assert!(assert_valid_macos_socket_path(&too_long).is_err());
}

#[test]
fn sandbox_cleans_up_files_and_processes_on_drop() {
    let root_path: PathBuf;
    let tracked_pid: u32;
    {
        let mut sandbox = TestSandbox::new().expect("create sandbox");
        root_path = sandbox.root_dir().to_path_buf();
        assert!(root_path.exists());

        let mut cmd = sandbox.command("/bin/sleep");
        cmd.arg("30");
        tracked_pid = sandbox.spawn_tracked(cmd).expect("spawn sleep");
        assert!(is_process_alive(tracked_pid));
    }

    assert!(
        !root_path.exists(),
        "sandbox directory {:?} must be removed on drop",
        root_path
    );
    assert!(
        !is_process_alive(tracked_pid),
        "tracked process {} must not survive sandbox drop",
        tracked_pid
    );
}

#[tokio::test]
async fn process_guard_kills_stubborn_process_group_with_no_orphans() {
    let mut sandbox = TestSandbox::new().expect("create sandbox");
    let child_pid_file = sandbox.root_dir().join("child.pid");
    let stubborn = sandbox
        .mock_agents()
        .write_stubborn_tree("stubborn.sh", &child_pid_file)
        .expect("write stubborn script");

    let cmd = sandbox.command(&stubborn);
    let pgid = sandbox.spawn_tracked(cmd).expect("spawn stubborn tree");

    // Wait until the script spawns its nested `sleep 60` child and writes the PID.
    let child_pid: u32 = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(25),
        "stubborn child pid file",
        || {
            let path = child_pid_file.clone();
            async move {
                let contents = fs::read_to_string(path).ok()?;
                contents.trim().parse::<u32>().ok()
            }
        },
    )
    .await
    .expect("read nested child pid");

    assert!(is_process_alive(pgid));
    assert!(is_process_alive(child_pid));

    // Short grace forces SIGTERM -> SIGKILL escalation across the whole process group.
    sandbox
        .cleanup_processes(Duration::from_millis(100))
        .expect("cleanup stubborn group");

    assert!(!is_process_alive(pgid), "group leader should be dead");
    assert!(
        !is_process_alive(child_pid),
        "nested child {} must also be dead (zero orphans)",
        child_pid
    );
    sandbox.assert_no_leaks().expect("no leaked process groups");
}

#[test]
fn pty_driver_runs_interactive_mock_agent_and_handles_resize() {
    let sandbox = TestSandbox::new().expect("create sandbox");
    let agent = sandbox
        .mock_agents()
        .write_interactive_echo("interactive.sh")
        .expect("write interactive agent");

    let mut pty = PtyTestDriver::spawn(&agent, &[], &sandbox.env_vars(), 80, 24)
        .expect("spawn interactive agent in macOS PTY");

    pty.wait_for_output("READY", Duration::from_secs(3))
        .expect("wait for READY");

    pty.write_line("hello-wells").expect("send input line");
    pty.wait_for_output("ECHO:hello-wells", Duration::from_secs(3))
        .expect("wait for echoed line");

    // Resize the real macOS PTY and verify the child sees the updated dimensions.
    pty.resize(110, 35).expect("resize PTY");
    pty.write_line("size").expect("query stty size");
    pty.wait_for_output("SIZE:35 110", Duration::from_secs(3))
        .expect("verify resized PTY dimensions");

    pty.write_line("quit").expect("send quit");
    pty.wait_for_output("BYE", Duration::from_secs(3))
        .expect("wait for BYE");
    let status = pty
        .wait_exit(Duration::from_secs(3))
        .expect("wait for clean exit");
    assert!(status.success(), "expected exit 0, got {:?}", status);
}

#[test]
fn osc_mock_agent_emits_valid_st_and_bel_sequences() {
    let sandbox = TestSandbox::new().expect("create sandbox");
    let steps = vec![
        OscStep::new("working")
            .app("claude")
            .terminator(OscTerminator::St),
        OscStep::new("blocked")
            .app("claude")
            .message("approve")
            .terminator(OscTerminator::Bel)
            .byte_by_byte(true),
        OscStep::new("done")
            .app("claude")
            .terminator(OscTerminator::St),
    ];

    let agent = sandbox
        .mock_agents()
        .write_osc_emitter("osc_emitter.py", &steps)
        .expect("write osc emitter");

    let mut pty = PtyTestDriver::spawn(&agent, &[], &sandbox.env_vars(), 80, 24)
        .expect("spawn osc emitter in PTY");

    pty.wait_for_output("STEP_2:done", Duration::from_secs(5))
        .expect("wait for final step");
    let status = pty
        .wait_exit(Duration::from_secs(3))
        .expect("wait for exit");
    assert!(status.success());

    let raw = pty.raw_output_snapshot();
    assert!(
        raw.windows(b"\x1b]7501;state=working:app=claude\x1b\\".len())
            .any(|w| w == b"\x1b]7501;state=working:app=claude\x1b\\"),
        "expected ST-terminated OSC 7501 working sequence"
    );
    assert!(
        raw.windows(b"\x1b]7501;state=blocked:app=claude:message=approve\x07".len())
            .any(|w| w == b"\x1b]7501;state=blocked:app=claude:message=approve\x07"),
        "expected BEL-terminated byte-split OSC 7501 blocked sequence"
    );
}

#[tokio::test]
async fn raw_socket_client_roundtrip_and_timeout_enforcement() {
    let sandbox = TestSandbox::new().expect("create sandbox");
    let sock_path = sandbox.socket_path().to_path_buf();

    let listener = UnixListener::bind(&sock_path).expect("bind Unix socket");

    // Minimal echo JSON-RPC responder to validate client framing and timeout.
    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept client");
        let (r, mut w) = stream.into_split();
        let mut reader = BufReader::new(r);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read req");
        let req: serde_json::Value = serde_json::from_str(&line).expect("parse req");
        let resp = json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": { "pong": req["method"] }
        });
        let mut out = serde_json::to_string(&resp).unwrap();
        out.push('\n');
        w.write_all(out.as_bytes()).await.expect("write resp");
        // Keep connection open without sending a second frame to test client read timeout.
        tokio::time::sleep(Duration::from_secs(2)).await;
    });

    let mut client = RawSocketClient::wait_and_connect(&sock_path, Duration::from_secs(2))
        .await
        .expect("connect to socket");

    let resp = client
        .rpc_call(1, "server.ping", json!({}), Duration::from_secs(2))
        .await
        .expect("rpc roundtrip");
    assert_eq!(resp["id"], 1);
    assert_eq!(resp["result"]["pong"], "server.ping");

    // Second read should fail deterministically within 150ms instead of hanging.
    let timed_out = client.recv_json(Duration::from_millis(150)).await;
    assert!(timed_out.is_err(), "expected strict read timeout");

    server_task.abort();
}

#[tokio::test]
async fn mock_daemon_answers_scripted_methods_and_rejects_unknown_ones() {
    let sandbox = TestSandbox::new().expect("create sandbox");
    let results = std::collections::BTreeMap::from([(
        "server.status".to_owned(),
        MockDaemon::status_result("9.9.9", "1.2.3", sandbox.socket_path()),
    )]);
    let mock = MockDaemon::start(sandbox.socket_path(), results).expect("start mock daemon");

    let mut client =
        RawSocketClient::wait_and_connect(sandbox.socket_path(), Duration::from_secs(2))
            .await
            .expect("connect to mock daemon");
    client
        .send_json(&json!({"jsonrpc": "2.0", "id": 1, "method": "server.status", "params": {}}))
        .await
        .expect("send status");
    let status = client
        .recv_json(Duration::from_secs(2))
        .await
        .expect("status response");
    assert_eq!(status["result"]["binary_version"], "1.2.3");
    assert_eq!(status["result"]["protocol_version"], "9.9.9");

    client
        .send_json(&json!({"jsonrpc": "2.0", "id": 2, "method": "session.spawn", "params": {}}))
        .await
        .expect("send unknown");
    let unknown = client
        .recv_json(Duration::from_secs(2))
        .await
        .expect("error response");
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(
        mock.requested_methods(),
        vec!["server.status", "session.spawn"]
    );

    drop(client);
    drop(mock);
    assert!(
        !sandbox.socket_path().exists(),
        "mock daemon removes its socket on drop"
    );
}

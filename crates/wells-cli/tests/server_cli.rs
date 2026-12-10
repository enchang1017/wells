use std::fs;
use std::time::Duration;

use serde_json::Value;
use wells_core::{DaemonClient, pid_path_for_socket};
use wells_protocol::PROTOCOL_VERSION;
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

#[tokio::test]
async fn wells_server_start_status_idempotent_start_and_stop_lifecycle() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let pid_path = pid_path_for_socket(sandbox.socket_path());

    // 1. Before starting, `wells server status` exits non-zero.
    let status_before = sandbox
        .command(wells_bin())
        .args(["server", "status", "--json"])
        .output()
        .expect("run wells server status before start");
    assert!(
        !status_before.status.success(),
        "status must fail when daemon is not running"
    );
    let before_json: Value =
        serde_json::from_slice(&status_before.stdout).expect("valid JSON when stopped");
    assert_eq!(before_json["running"].as_bool(), Some(false));

    // 2. `wells server start --json` launches detached daemon and returns status JSON.
    let start_out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start");
    assert!(
        start_out.status.success(),
        "server start failed: stderr={}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let start_json: Value =
        serde_json::from_slice(&start_out.stdout).expect("valid JSON from server start");
    let daemon_pid = start_json["pid"].as_u64().expect("pid must be present") as u32;
    assert!(daemon_pid > 0);
    sandbox.track_pgid(daemon_pid);

    assert_eq!(
        start_json["protocol_version"].as_str(),
        Some(PROTOCOL_VERSION)
    );
    assert_eq!(start_json["session_count"].as_u64(), Some(0));
    assert_eq!(
        start_json["socket_path"].as_str(),
        Some(sandbox.socket_path().to_string_lossy().as_ref())
    );

    // Verify PID file exists alongside socket and records the same PID.
    let pid_file_raw = fs::read_to_string(&pid_path).expect("daemon.pid must exist");
    assert_eq!(pid_file_raw.trim(), daemon_pid.to_string());

    // 3. `wells server status --json` reports the live daemon.
    let status_live = sandbox
        .command(wells_bin())
        .args(["server", "status", "--json"])
        .output()
        .expect("run wells server status");
    assert!(
        status_live.status.success(),
        "status must succeed while daemon runs: stderr={}",
        String::from_utf8_lossy(&status_live.stderr)
    );
    let live_json: Value =
        serde_json::from_slice(&status_live.stdout).expect("valid JSON from server status");
    assert_eq!(live_json["pid"].as_u64(), Some(u64::from(daemon_pid)));

    // 4. Calling `wells server start --json` a second time is idempotent and returns SAME PID.
    let start_again = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run second wells server start");
    assert!(start_again.status.success());
    let again_json: Value =
        serde_json::from_slice(&start_again.stdout).expect("valid JSON from second start");
    assert_eq!(
        again_json["pid"].as_u64(),
        Some(u64::from(daemon_pid)),
        "idempotent server start must return the exact same daemon PID"
    );

    // 5. `wells server stop --json` cleanly shuts down daemon and removes socket + PID file.
    let stop_out = sandbox
        .command(wells_bin())
        .args(["server", "stop", "--json"])
        .output()
        .expect("run wells server stop");
    assert!(
        stop_out.status.success(),
        "server stop failed: stderr={}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    let stop_json: Value =
        serde_json::from_slice(&stop_out.stdout).expect("valid JSON from server stop");
    assert_eq!(stop_json["stopped"].as_bool(), Some(true));
    assert_eq!(stop_json["was_running"].as_bool(), Some(true));
    assert_eq!(stop_json["pid"].as_u64(), Some(u64::from(daemon_pid)));

    assert!(
        fs::symlink_metadata(sandbox.socket_path()).is_err(),
        "socket must be removed after server stop"
    );
    assert!(
        fs::symlink_metadata(&pid_path).is_err(),
        "daemon.pid must be removed after server stop"
    );

    // 6. `wells server status` exits non-zero after stop, and second `server stop` is clean.
    let status_after = sandbox
        .command(wells_bin())
        .args(["server", "status"])
        .output()
        .expect("run wells server status after stop");
    assert!(!status_after.status.success());

    let stop_again = sandbox
        .command(wells_bin())
        .args(["server", "stop", "--json"])
        .output()
        .expect("run idempotent server stop");
    assert!(stop_again.status.success());
    let stop_again_json: Value =
        serde_json::from_slice(&stop_again.stdout).expect("valid JSON from second stop");
    assert_eq!(stop_again_json["was_running"].as_bool(), Some(false));

    // 7. Zero leaked processes.
    sandbox
        .assert_no_leaks()
        .expect("zero leaked daemon processes");
}

#[tokio::test]
async fn wells_server_start_recovers_from_stale_socket_file() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let pid_path = pid_path_for_socket(sandbox.socket_path());

    // Leave behind a stale socket file and dead PID file.
    fs::write(sandbox.socket_path(), b"stale-socket-placeholder").expect("write stale socket");
    fs::write(&pid_path, b"999998\n").expect("write stale pid");

    let start_out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("start daemon over stale socket");
    assert!(
        start_out.status.success(),
        "server start should recover stale socket: stderr={}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let start_json: Value =
        serde_json::from_slice(&start_out.stdout).expect("valid JSON from start");
    let daemon_pid = start_json["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(daemon_pid);

    let stop_out = sandbox
        .command(wells_bin())
        .args(["server", "stop"])
        .output()
        .expect("stop recovered daemon");
    assert!(stop_out.status.success());

    assert!(fs::symlink_metadata(sandbox.socket_path()).is_err());
    assert!(fs::symlink_metadata(&pid_path).is_err());
    sandbox
        .assert_no_leaks()
        .expect("zero leaked daemon processes");
}

#[tokio::test]
async fn wells_server_foreground_mode_and_shutdown_cleanup() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let pid_path = pid_path_for_socket(sandbox.socket_path());

    let mut fg_cmd = sandbox.command(wells_bin());
    fg_cmd.args(["server", "start", "--foreground"]);
    let fg_pid = sandbox
        .spawn_tracked(fg_cmd)
        .expect("spawn foreground daemon");

    let live_pid = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(25),
        "foreground daemon to become responsive",
        || async {
            let mut client = DaemonClient::connect(sandbox.socket_path()).await.ok()?;
            let status = client.status().await.ok()?;
            Some(status.pid)
        },
    )
    .await
    .expect("foreground daemon should answer status");
    assert_eq!(live_pid, fg_pid);

    // Send graceful shutdown RPC directly and wait for child process to be reaped cleanly.
    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect to foreground daemon");
    let shutdown = client.shutdown(false).await.expect("shutdown foreground");
    assert!(shutdown.shutting_down);
    drop(client);

    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "foreground daemon to exit and unlink socket/PID",
        || {
            let ready = sandbox.assert_no_leaks().is_ok()
                && fs::symlink_metadata(sandbox.socket_path()).is_err()
                && fs::symlink_metadata(&pid_path).is_err();
            std::future::ready(ready.then_some(()))
        },
    )
    .await
    .expect("foreground daemon should exit cleanly and remove socket + PID");
}

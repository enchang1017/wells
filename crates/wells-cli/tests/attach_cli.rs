use std::time::Duration;

use serde_json::Value;
use wells_core::DaemonClient;
use wells_test_harness::{PtyTestDriver, TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn start_daemon_and_track(sandbox: &mut TestSandbox) -> u32 {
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
    let json: Value = serde_json::from_slice(&start_out.stdout).expect("valid server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
    pid
}

fn stop_daemon_and_assert_clean(sandbox: &mut TestSandbox) {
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
    sandbox
        .assert_no_leaks()
        .expect("zero orphaned daemon or session processes");
}

fn spawn_interactive_session(sandbox: &mut TestSandbox, name: &str) {
    let script = sandbox
        .mock_agents()
        .write_interactive_echo(&format!("{name}.sh"))
        .expect("write interactive echo mock agent");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            name,
            "--json",
            "--",
            script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn interactive session");
    assert!(
        run_out.status.success(),
        "wells run --bg failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("session pid") as u32;
    sandbox.track_pgid(pid);

    // Wait for the agent's initial OSC 7501 `blocked` state so it is running in the background.
    let wait_out = sandbox
        .command(wells_bin())
        .args([
            "wait",
            name,
            "--state",
            "blocked",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("wait for session blocked");
    assert!(
        wait_out.status.success(),
        "wells wait blocked failed: stderr={}",
        String::from_utf8_lossy(&wait_out.stderr)
    );
}

async fn wait_for_plain_output(sandbox: &TestSandbox, target: &str, needle: &str) {
    let socket_path = sandbox.socket_path().to_path_buf();
    let target_owned = target.to_owned();
    let needle_owned = needle.to_owned();
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        &format!("session {target} output contains {needle:?}"),
        || {
            let socket_path = socket_path.clone();
            let target_owned = target_owned.clone();
            let needle_owned = needle_owned.clone();
            async move {
                let mut client = DaemonClient::connect(&socket_path).await.ok()?;
                let read = client
                    .session_read(&wells_protocol::SessionReadParams {
                        target: target_owned,
                        lines: None,
                        raw: false,
                    })
                    .await
                    .ok()?;
                read.content.contains(&needle_owned).then_some(())
            }
        },
    )
    .await
    .expect("session output reached expected text");
}

#[tokio::test]
async fn attach_replays_snapshot_streams_io_syncs_sigwinch_detaches_and_reattaches() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    spawn_interactive_session(&mut sandbox, "agent1");
    // Ensure `READY` has been processed into the VT100 screen while detached.
    wait_for_plain_output(&sandbox, "agent1", "READY").await;

    let env = sandbox.env_vars();

    // 1. Attach inside a real macOS PTY at 80x24.
    let mut pty1 = PtyTestDriver::spawn(wells_bin(), &["attach", "agent1"], &env, 80, 24)
        .expect("spawn wells attach agent1 in real PTY");

    // Verify initial VT100 formatted snapshot replay includes output emitted while detached.
    pty1.wait_for_output("READY", Duration::from_secs(3))
        .expect("attach snapshot must replay READY");

    // Send live interactive input and verify round-trip echo.
    pty1.write_line("hello-attach")
        .expect("write hello-attach to PTY");
    pty1.wait_for_output("ECHO:hello-attach", Duration::from_secs(3))
        .expect("live attach round-trip echo");

    // 2. Trigger real macOS PTY resize (100x30 -> SIGWINCH -> session.resize -> inner PTY).
    pty1.resize(100, 30)
        .expect("resize outer PTY to 100x30 (SIGWINCH)");

    // Wait deterministically until daemon confirms inner PTY & VT100 resized to 100x30.
    let socket_path = sandbox.socket_path().to_path_buf();
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "daemon resized agent1 to 100x30 after SIGWINCH",
        || {
            let socket_path = socket_path.clone();
            async move {
                let mut client = DaemonClient::connect(&socket_path).await.ok()?;
                let info = client.session_get("agent1").await.ok()?;
                (info.session.cols == 100 && info.session.rows == 30).then_some(())
            }
        },
    )
    .await
    .expect("SIGWINCH should propagate resize to daemon");

    // Ask the child shell to report `stty size` (`<rows> <cols>`) from its real PTY.
    pty1.write_line("size").expect("write size query");
    pty1.wait_for_output("SIZE:30 100", Duration::from_secs(3))
        .expect("child process must observe resized PTY dimensions (30 100)");

    // 3. Detach via Ctrl+\ (0x1C) and verify `wells attach` exits 0 without killing the session.
    pty1.send_ctrl_backslash()
        .expect("send Ctrl+\\ detach sequence");
    let detach_status = pty1
        .wait_exit(Duration::from_secs(3))
        .expect("wells attach must exit cleanly on Ctrl+\\");
    assert!(
        detach_status.success(),
        "expected exit code 0 on detach, got: {detach_status:?}"
    );
    drop(pty1);

    // Confirm `wells ls --json` still shows `agent1` as Running.
    let ls_out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("run wells ls --json");
    assert!(ls_out.status.success(), "wells ls failed");
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("valid ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    let agent1 = sessions
        .iter()
        .find(|s| s["name"].as_str() == Some("agent1"))
        .expect("agent1 must still exist in ls");
    assert_eq!(
        agent1["process"]["kind"].as_str(),
        Some("running"),
        "agent1 must remain running after detach: {agent1}"
    );

    // 4. Re-attach a second time and verify full continuity + clean exit when session terminates.
    let mut pty2 = PtyTestDriver::spawn(wells_bin(), &["attach", "agent1"], &env, 100, 30)
        .expect("spawn second wells attach agent1 in real PTY");
    pty2.wait_for_output("ECHO:hello-attach", Duration::from_secs(3))
        .expect("re-attach snapshot must preserve prior session screen content");

    pty2.write_line("quit")
        .expect("send quit to terminate interactive session");
    pty2.wait_for_output("BYE", Duration::from_secs(3))
        .expect("receive BYE before session exit");
    let exit_status = pty2
        .wait_exit(Duration::from_secs(3))
        .expect("wells attach must exit cleanly when underlying session terminates");
    assert!(
        exit_status.success(),
        "expected exit code 0 on session termination, got: {exit_status:?}"
    );
    drop(pty2);

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn multi_client_attach_broadcasts_live_output_to_both_clients() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    spawn_interactive_session(&mut sandbox, "shared");
    wait_for_plain_output(&sandbox, "shared", "READY").await;

    let env = sandbox.env_vars();

    // Attach TWO interactive clients concurrently to the same running session.
    let mut client1 = PtyTestDriver::spawn(wells_bin(), &["attach", "shared"], &env, 80, 24)
        .expect("spawn attach client #1");
    let mut client2 = PtyTestDriver::spawn(wells_bin(), &["attach", "shared"], &env, 80, 24)
        .expect("spawn attach client #2");

    client1
        .wait_for_output("READY", Duration::from_secs(3))
        .expect("client #1 initial snapshot");
    client2
        .wait_for_output("READY", Duration::from_secs(3))
        .expect("client #2 initial snapshot");

    // Input sent from client #1 must broadcast live PTY output to BOTH clients.
    client1
        .write_line("ping-both")
        .expect("send ping-both from client #1");
    client1
        .wait_for_output("ECHO:ping-both", Duration::from_secs(3))
        .expect("client #1 receives ECHO:ping-both");
    client2
        .wait_for_output("ECHO:ping-both", Duration::from_secs(3))
        .expect("client #2 receives broadcast ECHO:ping-both");

    // Detach client #1 via Ctrl+\; client #1 exits 0 while client #2 stays live.
    client1
        .send_ctrl_backslash()
        .expect("detach client #1 with Ctrl+\\");
    let status1 = client1
        .wait_exit(Duration::from_secs(3))
        .expect("client #1 exits on detach");
    assert!(
        status1.success(),
        "client #1 must exit 0 on detach, got: {status1:?}"
    );
    drop(client1);

    // Client #2 can continue interacting and cleanly observe session termination.
    client2
        .write_line("still-alive")
        .expect("send still-alive from client #2");
    client2
        .wait_for_output("ECHO:still-alive", Duration::from_secs(3))
        .expect("client #2 receives ECHO:still-alive");

    client2
        .write_line("quit")
        .expect("send quit from client #2");
    client2
        .wait_for_output("BYE", Duration::from_secs(3))
        .expect("client #2 receives BYE");
    let status2 = client2
        .wait_exit(Duration::from_secs(3))
        .expect("client #2 exits cleanly on session termination");
    assert!(
        status2.success(),
        "client #2 must exit 0 on session termination, got: {status2:?}"
    );
    drop(client2);

    stop_daemon_and_assert_clean(&mut sandbox);
}

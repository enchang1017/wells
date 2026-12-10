use std::time::Duration;

use serde_json::Value;
use wells_core::DaemonClient;
use wells_protocol::SessionResizeParams;
use wells_test_harness::{TestSandbox, wait_until};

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

fn read_session_plain(sandbox: &TestSandbox, target: &str) -> String {
    let out = sandbox
        .command(wells_bin())
        .args(["read", target])
        .output()
        .expect("run wells read");
    assert!(
        out.status.success(),
        "wells read {target} failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn find_session_in_ls(sandbox: &TestSandbox, name: &str) -> Option<Value> {
    let out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ls_json: Value = serde_json::from_slice(&out.stdout).ok()?;
    ls_json["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["name"].as_str() == Some(name))
        .cloned()
}

#[tokio::test]
async fn interactive_echo_read_send_raw_resize_and_exited_send_error() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let script = sandbox
        .mock_agents()
        .write_interactive_echo("interactive.sh")
        .expect("write interactive mock agent");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "echo",
            "--json",
            "--",
            script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn interactive echo");
    assert!(
        run_out.status.success(),
        "wells run failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("echo pid") as u32;
    sandbox.track_pgid(pid);

    // Wait until rendered `wells read echo` shows READY.
    let ready_text = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "interactive agent to print READY",
        || {
            let text = read_session_plain(&sandbox, "echo");
            std::future::ready(text.contains("READY").then_some(text))
        },
    )
    .await
    .expect("interactive echo should become READY");
    assert!(
        !ready_text.contains('\x1b') && !ready_text.contains("7501"),
        "default rendered read must strip OSC 7501 / ANSI escape sequences, got: {ready_text:?}"
    );

    // Send prompt via `wells send echo "hello-vt100"`.
    let send_out = sandbox
        .command(wells_bin())
        .args(["send", "echo", "hello-vt100", "--json"])
        .output()
        .expect("wells send hello-vt100");
    assert!(
        send_out.status.success(),
        "wells send failed: stderr={}",
        String::from_utf8_lossy(&send_out.stderr)
    );
    let send_json: Value = serde_json::from_slice(&send_out.stdout).expect("send JSON");
    assert_eq!(send_json["bytes_written"].as_u64(), Some(12)); // "hello-vt100" (11) + '\r' (1)

    // Verify rendered `wells read echo` shows `ECHO:hello-vt100` cleanly.
    let echoed = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "interactive agent to echo hello-vt100",
        || {
            let text = read_session_plain(&sandbox, "echo");
            std::future::ready(text.contains("ECHO:hello-vt100").then_some(text))
        },
    )
    .await
    .expect("interactive echo should output ECHO:hello-vt100");
    assert!(
        !echoed.contains('\x1b') && !echoed.contains("7501"),
        "default read must not leak raw escape sequences, got: {echoed:?}"
    );

    // Verify `--raw` preserves raw OSC 7501 escape sequences.
    let raw_out = sandbox
        .command(wells_bin())
        .args(["read", "echo", "--raw", "--json"])
        .output()
        .expect("wells read --raw --json");
    assert!(raw_out.status.success());
    let raw_json: Value = serde_json::from_slice(&raw_out.stdout).expect("raw read JSON");
    assert_eq!(raw_json["raw"].as_bool(), Some(true));
    let raw_content = raw_json["content"].as_str().expect("raw content string");
    assert!(
        raw_content.contains("\x1b]7501;"),
        "raw read must preserve OSC 7501 escape sequence, got: {raw_content:?}"
    );

    // Verify `session.resize` resizes both the real macOS PTY and VT100 screen.
    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect DaemonClient for resize");
    let resized = client
        .session_resize(&SessionResizeParams {
            target: "echo".to_owned(),
            cols: 100,
            rows: 30,
        })
        .await
        .expect("session.resize");
    assert_eq!(resized.cols, 100);
    assert_eq!(resized.rows, 30);

    let send_size = sandbox
        .command(wells_bin())
        .args(["send", "echo", "size"])
        .output()
        .expect("wells send size");
    assert!(send_size.status.success());

    let after_resize = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "interactive agent to report resized stty dimensions",
        || {
            let text = read_session_plain(&sandbox, "echo");
            std::future::ready(text.contains("SIZE:30 100").then_some(text))
        },
    )
    .await
    .expect("stty size inside PTY must reflect resized 30x100 dimensions");
    assert!(after_resize.contains("SIZE:30 100"));

    // Send `quit` to exit cleanly.
    let send_quit = sandbox
        .command(wells_bin())
        .args(["send", "echo", "quit"])
        .output()
        .expect("wells send quit");
    assert!(send_quit.status.success());

    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "echo session to exit after quit",
        || {
            let exited = find_session_in_ls(&sandbox, "echo")
                .filter(|s| s["process"]["kind"].as_str() == Some("exited"));
            std::future::ready(exited)
        },
    )
    .await
    .expect("echo session must exit after receiving quit");

    // Sending to an exited session must fail cleanly with a non-zero exit code.
    let send_after_exit = sandbox
        .command(wells_bin())
        .args(["send", "echo", "too-late"])
        .output()
        .expect("wells send to exited session");
    assert!(
        !send_after_exit.status.success(),
        "wells send to exited session must fail with non-zero exit code"
    );
    let stderr = String::from_utf8_lossy(&send_after_exit.stderr);
    assert!(
        stderr.contains("-32003") || stderr.contains("exited"),
        "expected exited session error message, got: {stderr:?}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn send_ctrl_c_interrupts_sleeping_session_promptly() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "sleeper",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "echo SLEEP_READY; exec sleep 30",
        ])
        .output()
        .expect("spawn sleeper");
    assert!(
        run_out.status.success(),
        "spawn sleeper failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("sleeper pid") as u32;
    sandbox.track_pgid(pid);

    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "sleeper to print SLEEP_READY",
        || {
            let text = read_session_plain(&sandbox, "sleeper");
            std::future::ready(text.contains("SLEEP_READY").then_some(()))
        },
    )
    .await
    .expect("sleeper should print SLEEP_READY");

    // Send Ctrl-C via `--keys ctrl-c`.
    let send_out = sandbox
        .command(wells_bin())
        .args(["send", "sleeper", "--keys", "ctrl-c", "--json"])
        .output()
        .expect("wells send --keys ctrl-c");
    assert!(
        send_out.status.success(),
        "wells send --keys ctrl-c failed: stderr={}",
        String::from_utf8_lossy(&send_out.stderr)
    );
    let send_json: Value = serde_json::from_slice(&send_out.stdout).expect("send ctrl-c JSON");
    assert_eq!(send_json["bytes_written"].as_u64(), Some(1));

    // Session must exit promptly after receiving SIGINT.
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "sleeper session to exit after ctrl-c",
        || {
            let exited = find_session_in_ls(&sandbox, "sleeper")
                .filter(|s| s["process"]["kind"].as_str() == Some("exited"));
            std::future::ready(exited)
        },
    )
    .await
    .expect("sleeper must exit promptly after ctrl-c");

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn high_throughput_scrollback_stress_returns_exact_tail_20_lines() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "burst",
            "--json",
            "--",
            "python3",
            "-c",
            "for i in range(1, 10001): print(f'LINE_{i}')",
        ])
        .output()
        .expect("spawn 10k-line burst");
    assert!(
        run_out.status.success(),
        "spawn burst failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("burst pid") as u32;
    sandbox.track_pgid(pid);

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(25),
        "10k-line burst session to exit",
        || {
            let exited = find_session_in_ls(&sandbox, "burst")
                .filter(|s| s["process"]["kind"].as_str() == Some("exited"));
            std::future::ready(exited)
        },
    )
    .await
    .expect("burst session must finish and exit");

    // Verify `wells read burst --lines 20 --json` returns exact LINE_9981..=LINE_10000.
    let read_out = sandbox
        .command(wells_bin())
        .args(["read", "burst", "--lines", "20", "--json"])
        .output()
        .expect("wells read burst --lines 20 --json");
    assert!(
        read_out.status.success(),
        "wells read failed: stderr={}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    let read_json: Value = serde_json::from_slice(&read_out.stdout).expect("read JSON");
    assert_eq!(read_json["raw"].as_bool(), Some(false));
    assert_eq!(read_json["truncated"].as_bool(), Some(true));

    let content = read_json["content"].as_str().expect("content string");
    let actual_lines: Vec<&str> = content.lines().collect();
    let expected_lines: Vec<String> = (9981..=10000).map(|i| format!("LINE_{i}")).collect();
    assert_eq!(
        actual_lines,
        expected_lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        "tail 20 lines must match LINE_9981..=LINE_10000 exactly"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

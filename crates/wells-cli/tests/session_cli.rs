use std::fs;
use std::time::Duration;

use serde_json::Value;
use wells_test_harness::{TestSandbox, is_process_alive, wait_until};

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

#[tokio::test]
async fn background_run_injects_wells_env_survives_cli_and_updates_status() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let env_file = sandbox.root_dir().join("worker_env.txt");
    let env_file_str = env_file.to_string_lossy().into_owned();

    // Auto-start daemon via `wells run --bg` (without calling `server start` first).
    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "worker",
            "--env",
            "CUSTOM_VAR=alpha=beta",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            &format!("env > \"{env_file_str}.tmp\" && mv \"{env_file_str}.tmp\" \"{env_file_str}\"; sleep 30"),
        ])
        .output()
        .expect("run wells run --bg");
    assert!(
        run_out.status.success(),
        "wells run --bg failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );

    // Track auto-started daemon PID for leak checks.
    let status_out = sandbox
        .command(wells_bin())
        .args(["server", "status", "--json"])
        .output()
        .expect("wells server status");
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).expect("status JSON");
    let daemon_pid = status_json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(daemon_pid);
    assert_eq!(status_json["session_count"].as_u64(), Some(1));
    assert_eq!(status_json["running_session_count"].as_u64(), Some(1));

    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let session = &spawn_json["session"];
    let session_id = session["id"].as_str().expect("session id").to_owned();
    assert_eq!(session_id.len(), 8);
    assert_eq!(session["name"].as_str(), Some("worker"));
    let child_pid = session["process"]["pid"].as_u64().expect("running pid") as u32;
    sandbox.track_pgid(child_pid);

    // Background process must survive after `wells run --bg` exited.
    assert!(
        is_process_alive(child_pid),
        "background session pid {child_pid} must remain alive after CLI exits"
    );

    // `wells ls --json` lists the running worker session.
    let ls_out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"].as_str(), Some(session_id.as_str()));
    assert_eq!(sessions[0]["name"].as_str(), Some("worker"));
    assert_eq!(sessions[0]["process"]["kind"].as_str(), Some("running"));

    // Wait for child to finish writing its captured environment variables.
    let env_contents = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "child process to dump env file",
        || {
            let content = fs::read_to_string(&env_file).ok();
            std::future::ready(content)
        },
    )
    .await
    .expect("env dump file should be written");

    let expected_socket = format!("WELLS_SOCKET={}", sandbox.socket_path().to_string_lossy());
    let expected_id = format!("WELLS_SESSION_ID={session_id}");
    assert!(
        env_contents.lines().any(|l| l == expected_id),
        "missing {expected_id} in:\n{env_contents}"
    );
    assert!(
        env_contents
            .lines()
            .any(|l| l == "WELLS_SESSION_NAME=worker"),
        "missing WELLS_SESSION_NAME=worker in:\n{env_contents}"
    );
    assert!(
        env_contents.lines().any(|l| l == expected_socket),
        "missing {expected_socket} in:\n{env_contents}"
    );
    assert!(
        env_contents.lines().any(|l| l == "TERM=xterm-256color"),
        "missing TERM=xterm-256color in:\n{env_contents}"
    );
    assert!(
        env_contents.lines().any(|l| l == "COLORTERM=truecolor"),
        "missing COLORTERM=truecolor in:\n{env_contents}"
    );
    assert!(
        env_contents.lines().any(|l| l == "CUSTOM_VAR=alpha=beta"),
        "missing CUSTOM_VAR=alpha=beta in:\n{env_contents}"
    );

    // Stopping daemon must terminate the still-running background session with zero orphans.
    stop_daemon_and_assert_clean(&mut sandbox);
    assert!(
        !is_process_alive(child_pid),
        "daemon shutdown must terminate active session pid {child_pid}"
    );
}

#[tokio::test]
async fn foreground_run_streams_output_and_propagates_exact_exit_code() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--name",
            "exit42",
            "--",
            "/bin/sh",
            "-c",
            "echo hello-from-wells; exit 42",
        ])
        .output()
        .expect("run foreground wells run");

    assert_eq!(
        run_out.status.code(),
        Some(42),
        "foreground wells run must propagate child exit code 42; stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&run_out.stdout);
    assert!(
        stdout.contains("hello-from-wells"),
        "expected streamed output to contain 'hello-from-wells', got: {stdout:?}"
    );

    // Exited session record must remain in `wells ls` until removed.
    let ls_out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["name"].as_str(), Some("exit42"));
    assert_eq!(sessions[0]["process"]["kind"].as_str(), Some("exited"));
    assert_eq!(sessions[0]["process"]["exit_code"].as_i64(), Some(42));

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn kill_escalates_sigkill_on_stubborn_process_tree_leaving_zero_orphans() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let child_pid_file = sandbox.root_dir().join("stubborn_child.pid");
    let stubborn_script = sandbox
        .mock_agents()
        .write_stubborn_tree("stubborn.sh", &child_pid_file)
        .expect("write stubborn mock agent");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "stubborn",
            "--json",
            "--",
            stubborn_script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn stubborn process tree");
    assert!(
        run_out.status.success(),
        "failed to spawn stubborn tree: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let parent_pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("parent pid") as u32;
    sandbox.track_pgid(parent_pid);

    // Wait for the stubborn script to spawn its nested `sleep 60` child and write child.pid.
    let nested_child_pid = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "stubborn script to write nested child PID",
        || {
            let pid = fs::read_to_string(&child_pid_file)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .filter(|&p| p > 0);
            std::future::ready(pid)
        },
    )
    .await
    .expect("nested child PID must be written");

    assert!(
        is_process_alive(parent_pid),
        "stubborn parent must be alive"
    );
    assert!(
        is_process_alive(nested_child_pid),
        "nested sleep child must be alive before kill"
    );

    // Kill with short grace period -> must escalate to SIGKILL and wipe out entire process group.
    let kill_out = sandbox
        .command(wells_bin())
        .args(["kill", "stubborn", "--grace-ms", "150", "--json"])
        .output()
        .expect("wells kill stubborn");
    assert!(
        kill_out.status.success(),
        "wells kill failed: stderr={}",
        String::from_utf8_lossy(&kill_out.stderr)
    );
    let kill_json: Value = serde_json::from_slice(&kill_out.stdout).expect("kill JSON");
    assert_eq!(kill_json["escalated_sigkill"].as_bool(), Some(true));
    assert_eq!(
        kill_json["session"]["process"]["kind"].as_str(),
        Some("exited")
    );

    assert!(
        !is_process_alive(parent_pid),
        "stubborn parent pid {parent_pid} must be dead after kill"
    );
    assert!(
        !is_process_alive(nested_child_pid),
        "nested child pid {nested_child_pid} must be dead after process-group SIGKILL"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn rm_refuses_running_session_without_force_and_succeeds_with_force_or_after_exit() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    // 1. Spawn a long-lived running session.
    let spawn_running = sandbox
        .command(wells_bin())
        .args([
            "run", "--bg", "--name", "sleeper", "--json", "--", "/bin/sh", "-c", "sleep 30",
        ])
        .output()
        .expect("spawn sleeper");
    assert!(spawn_running.status.success());
    let spawn_json: Value = serde_json::from_slice(&spawn_running.stdout).expect("spawn JSON");
    let sleeper_pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("sleeper pid") as u32;
    sandbox.track_pgid(sleeper_pid);

    // `wells rm sleeper` without `--force` must fail (non-zero exit).
    let rm_refused = sandbox
        .command(wells_bin())
        .args(["rm", "sleeper"])
        .output()
        .expect("wells rm sleeper without force");
    assert!(
        !rm_refused.status.success(),
        "wells rm must refuse running session without --force"
    );
    assert!(is_process_alive(sleeper_pid));

    // `wells rm sleeper --force --json` must terminate and remove it.
    let rm_forced = sandbox
        .command(wells_bin())
        .args(["rm", "sleeper", "--force", "--json"])
        .output()
        .expect("wells rm sleeper --force");
    assert!(
        rm_forced.status.success(),
        "wells rm --force failed: stderr={}",
        String::from_utf8_lossy(&rm_forced.stderr)
    );
    let rm_forced_json: Value = serde_json::from_slice(&rm_forced.stdout).expect("rm force JSON");
    assert_eq!(rm_forced_json["removed"].as_bool(), Some(true));
    assert!(
        !is_process_alive(sleeper_pid),
        "forced rm must terminate sleeper process"
    );

    // 2. Spawn a short-lived session that exits normally, then remove it without `--force`.
    let fg_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--name",
            "short-lived",
            "--",
            "/bin/sh",
            "-c",
            "exit 0",
        ])
        .output()
        .expect("run short-lived");
    assert!(fg_out.status.success());

    let rm_exited = sandbox
        .command(wells_bin())
        .args(["rm", "short-lived", "--json"])
        .output()
        .expect("wells rm short-lived");
    assert!(
        rm_exited.status.success(),
        "wells rm must succeed on exited session: stderr={}",
        String::from_utf8_lossy(&rm_exited.stderr)
    );
    let rm_exited_json: Value = serde_json::from_slice(&rm_exited.stdout).expect("rm exited JSON");
    assert_eq!(rm_exited_json["removed"].as_bool(), Some(true));

    // Registry must now be empty.
    let ls_out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls after removals");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    assert_eq!(
        ls_json["sessions"].as_array().map(Vec::len),
        Some(0),
        "all sessions should be removed"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn kill_all_terminates_every_running_session() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let mut pids = Vec::new();
    for name in ["sleeper-a", "sleeper-b"] {
        let out = sandbox
            .command(wells_bin())
            .args([
                "run", "--bg", "--name", name, "--json", "--", "/bin/sh", "-c", "sleep 30",
            ])
            .output()
            .expect("spawn sleeper");
        assert!(out.status.success());
        let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
        let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
        sandbox.track_pgid(pid);
        pids.push(pid);
    }

    let kill_out = sandbox
        .command(wells_bin())
        .args(["kill", "--all", "--force", "--json"])
        .output()
        .expect("wells kill --all");
    assert!(
        kill_out.status.success(),
        "wells kill --all failed: stderr={}",
        String::from_utf8_lossy(&kill_out.stderr)
    );
    let json: Value = serde_json::from_slice(&kill_out.stdout).expect("kill --all JSON");
    assert_eq!(json["killed"].as_array().map(Vec::len), Some(2));
    assert_eq!(json["failed"].as_array().map(Vec::len), Some(0));
    for pid in pids {
        assert!(
            !is_process_alive(pid),
            "pid {pid} must be dead after kill --all"
        );
    }

    let again = sandbox
        .command(wells_bin())
        .args(["kill", "--all"])
        .output()
        .expect("wells kill --all with nothing running");
    assert!(again.status.success());
    assert_eq!(
        String::from_utf8_lossy(&again.stdout).trim(),
        "no running sessions"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

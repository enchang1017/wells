use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use wells_core::{
    DaemonServer, MachineHealth, MachineTunnelHandle, ReconnectBackoff, RuntimePaths,
};
use wells_test_harness::{PtyTestDriver, TestSandbox};

fn wells_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wells"))
}

fn sandbox_paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: wells_core::pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn start_daemon_cli(sandbox: &mut TestSandbox) -> u32 {
    let out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start --json");
    assert!(
        out.status.success(),
        "server start failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("parse server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
    pid
}

fn stop_daemon_cli(sandbox: &TestSandbox) {
    let out = sandbox
        .command(wells_bin())
        .args(["server", "stop"])
        .output()
        .expect("run wells server stop");
    assert!(
        out.status.success(),
        "server stop failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn multi_daemon_federation_machine_crud_ls_and_attach_routing() {
    let mut local_sb = TestSandbox::new().expect("create local sandbox");
    let mut alpha_sb = TestSandbox::new().expect("create alpha sandbox");
    let mut beta_sb = TestSandbox::new().expect("create beta sandbox");

    start_daemon_cli(&mut local_sb);
    start_daemon_cli(&mut alpha_sb);
    start_daemon_cli(&mut beta_sb);

    // Spawn an interactive mock agent inside each isolated daemon.
    let local_agent = local_sb
        .mock_agents()
        .write_interactive_echo("local_agent.sh")
        .expect("write local mock agent");
    let alpha_agent = alpha_sb
        .mock_agents()
        .write_interactive_echo("alpha_agent.sh")
        .expect("write alpha mock agent");
    let beta_agent = beta_sb
        .mock_agents()
        .write_interactive_echo("beta_agent.sh")
        .expect("write beta mock agent");

    for (sb, name, script) in [
        (&local_sb, "local-worker", &local_agent),
        (&alpha_sb, "alpha-worker", &alpha_agent),
        (&beta_sb, "beta-worker", &beta_agent),
    ] {
        let run_out = sb
            .command(wells_bin())
            .args(["run", "--bg", "--name", name, "--"])
            .arg(script)
            .output()
            .expect("spawn interactive agent");
        assert!(
            run_out.status.success(),
            "spawn {name} failed: {}",
            String::from_utf8_lossy(&run_out.stderr)
        );

        let wait_out = sb
            .command(wells_bin())
            .args(["wait", name, "--state", "blocked", "--timeout", "5"])
            .output()
            .expect("wait for blocked");
        assert!(
            wait_out.status.success(),
            "wait {name} failed: {}",
            String::from_utf8_lossy(&wait_out.stderr)
        );
    }

    // Register both remote TestSandbox daemons under distinct machine aliases.
    let add_alpha = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@alpha.example",
            "--name",
            "alpha",
            "--local-socket",
            &alpha_sb.socket_path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("wells machine add alpha");
    assert!(
        add_alpha.status.success(),
        "machine add alpha failed: {}",
        String::from_utf8_lossy(&add_alpha.stderr)
    );
    let add_alpha_json: Value = serde_json::from_slice(&add_alpha.stdout).expect("alpha add JSON");
    assert_eq!(add_alpha_json["machine"]["alias"].as_str(), Some("alpha"));
    assert_eq!(
        add_alpha_json["ssh_command"]["program"].as_str(),
        Some("ssh")
    );

    let add_beta = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "ops@beta.example",
            "--name",
            "beta",
            "--port",
            "2222",
            "--local-socket",
            &beta_sb.socket_path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("wells machine add beta");
    assert!(
        add_beta.status.success(),
        "machine add beta failed: {}",
        String::from_utf8_lossy(&add_beta.stderr)
    );

    // Duplicate alias must be rejected cleanly.
    let dup_alpha = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@other.example",
            "--name",
            "alpha",
            "--local-socket",
            &alpha_sb.socket_path().display().to_string(),
        ])
        .output()
        .expect("duplicate machine add");
    assert!(!dup_alpha.status.success());

    // `wells machine ls --json` should report both remote daemons online with 1 session each.
    let mls_out = local_sb
        .command(wells_bin())
        .args(["machine", "ls", "--json"])
        .output()
        .expect("wells machine ls --json");
    assert!(mls_out.status.success());
    let mls_json: Value = serde_json::from_slice(&mls_out.stdout).expect("machine ls JSON");
    let machines = mls_json["machines"].as_array().expect("machines array");
    assert_eq!(machines.len(), 2);
    assert_eq!(machines[0]["alias"].as_str(), Some("alpha"));
    assert_eq!(machines[0]["health"]["state"].as_str(), Some("online"));
    assert_eq!(machines[0]["session_count"].as_u64(), Some(1));
    assert_eq!(machines[1]["alias"].as_str(), Some("beta"));
    assert_eq!(machines[1]["health"]["state"].as_str(), Some("online"));
    assert_eq!(machines[1]["session_count"].as_u64(), Some(1));

    // `wells ls` table must show the MACHINE column across local + alpha + beta.
    let ls_table_out = local_sb
        .command(wells_bin())
        .args(["ls"])
        .output()
        .expect("wells ls");
    assert!(ls_table_out.status.success());
    let ls_table = String::from_utf8_lossy(&ls_table_out.stdout);
    let header = ls_table.lines().next().expect("table header");
    assert!(
        header.contains("MACHINE"),
        "header missing MACHINE: {header}"
    );
    assert!(ls_table.contains("local") && ls_table.contains("local-worker"));
    assert!(ls_table.contains("alpha") && ls_table.contains("alpha-worker"));
    assert!(ls_table.contains("beta") && ls_table.contains("beta-worker"));

    // `wells ls --json` annotates every federated session with its machine alias.
    let ls_json_out = local_sb
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json");
    assert!(ls_json_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_json_out.stdout).expect("ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 3);
    assert!(
        sessions
            .iter()
            .any(|s| s["machine"] == "local" && s["name"] == "local-worker")
    );
    assert!(
        sessions
            .iter()
            .any(|s| s["machine"] == "alpha" && s["name"] == "alpha-worker")
    );
    assert!(
        sessions
            .iter()
            .any(|s| s["machine"] == "beta" && s["name"] == "beta-worker")
    );

    // `wells attach alpha:alpha-worker` routes interactively to alpha's real PTY and detaches cleanly.
    let mut pty = PtyTestDriver::spawn(
        wells_bin(),
        &["attach", "alpha:alpha-worker"],
        &local_sb.env_vars(),
        80,
        24,
    )
    .expect("spawn wells attach alpha:alpha-worker in real PTY");
    pty.wait_for_output("READY", Duration::from_secs(3))
        .expect("attach replay READY from alpha");
    pty.write_line("hello-from-federation")
        .expect("send input to alpha");
    pty.wait_for_output("ECHO:hello-from-federation", Duration::from_secs(3))
        .expect("receive live echo from alpha");
    pty.send_ctrl_backslash().expect("detach with Ctrl+\\");
    let detach_status = pty
        .wait_exit(Duration::from_secs(3))
        .expect("attach exit after detach");
    assert!(detach_status.success(), "expected clean exit 0 on detach");

    // `wells send` and `wells read` also route cleanly to `beta:beta-worker`.
    let send_beta = local_sb
        .command(wells_bin())
        .args(["send", "beta:beta-worker", "ping-beta"])
        .output()
        .expect("wells send beta:beta-worker");
    assert!(
        send_beta.status.success(),
        "send beta failed: {}",
        String::from_utf8_lossy(&send_beta.stderr)
    );
    let wait_beta = local_sb
        .command(wells_bin())
        .args([
            "wait",
            "beta:beta-worker",
            "--state",
            "blocked",
            "--timeout",
            "5",
        ])
        .output()
        .expect("wait beta");
    assert!(wait_beta.status.success());

    let read_beta = local_sb
        .command(wells_bin())
        .args(["read", "beta:beta-worker"])
        .output()
        .expect("wells read beta:beta-worker");
    assert!(read_beta.status.success());
    let read_beta_text = String::from_utf8_lossy(&read_beta.stdout);
    assert!(
        read_beta_text.contains("ECHO:ping-beta"),
        "expected beta echo, got:\n{read_beta_text}"
    );

    // `wells machine rm beta` removes beta from federation.
    let rm_beta = local_sb
        .command(wells_bin())
        .args(["machine", "rm", "beta", "--json"])
        .output()
        .expect("wells machine rm beta");
    assert!(rm_beta.status.success());

    let ls_after_rm = local_sb
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json after rm");
    assert!(ls_after_rm.status.success());
    let after_json: Value = serde_json::from_slice(&ls_after_rm.stdout).expect("after rm JSON");
    let after_sessions = after_json["sessions"].as_array().expect("sessions array");
    assert_eq!(after_sessions.len(), 2);
    assert!(!after_sessions.iter().any(|s| s["machine"] == "beta"));

    // Clean teardown & zero leaked processes across all three sandboxes.
    stop_daemon_cli(&local_sb);
    stop_daemon_cli(&alpha_sb);
    stop_daemon_cli(&beta_sb);
    local_sb.assert_no_leaks().expect("no local leaks");
    alpha_sb.assert_no_leaks().expect("no alpha leaks");
    beta_sb.assert_no_leaks().expect("no beta leaks");
}

#[tokio::test]
async fn machine_health_monitor_tracks_offline_reconnect_and_graceful_ls_degradation() {
    let mut local_sb = TestSandbox::new().expect("create local sandbox");
    let remote_sb = TestSandbox::new().expect("create remote sandbox");

    // Start local daemon via CLI and remote daemon in-process for deterministic stop/restart.
    start_daemon_cli(&mut local_sb);

    let remote_paths = sandbox_paths(&remote_sb);
    let remote_server_1 = DaemonServer::bind(remote_paths.clone())
        .await
        .expect("bind remote daemon #1");
    let shutdown_1 = remote_server_1.shutdown_handle();
    let task_1 = tokio::spawn(async move { remote_server_1.run().await });

    // Register remote daemon as `alpha` inside local sandbox.
    let add_out = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@alpha.example",
            "--name",
            "alpha",
            "--local-socket",
            &remote_sb.socket_path().display().to_string(),
        ])
        .output()
        .expect("register alpha");
    assert!(add_out.status.success());

    // Start reactive health monitor with short backoff for deterministic fast test execution.
    let monitor = MachineTunnelHandle::spawn_health_monitor(
        remote_sb.socket_path().to_path_buf(),
        ReconnectBackoff::new(Duration::from_millis(25), Duration::from_millis(100), 2),
        Duration::from_millis(25),
    );
    let mut health_rx = monitor.subscribe_health();

    // 1. Transitions cleanly to Online while remote daemon #1 is alive.
    tokio::time::timeout(
        Duration::from_secs(3),
        health_rx.wait_for(|h| h.is_online()),
    )
    .await
    .expect("timeout waiting for Online")
    .expect("health channel open");

    // 2. Stop remote daemon #1 -> monitor transitions to Offline and `wells ls` degrades gracefully.
    shutdown_1.trigger();
    task_1
        .await
        .expect("join remote daemon #1")
        .expect("clean shutdown #1");

    tokio::time::timeout(
        Duration::from_secs(3),
        health_rx.wait_for(|h| matches!(h, MachineHealth::Offline { .. })),
    )
    .await
    .expect("timeout waiting for Offline")
    .expect("health channel open");

    let ls_degraded = local_sb
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json while alpha offline");
    assert!(
        ls_degraded.status.success(),
        "wells ls must still succeed when a remote machine is offline"
    );
    let degraded_json: Value =
        serde_json::from_slice(&ls_degraded.stdout).expect("degraded ls JSON");
    let warnings = degraded_json["warnings"]
        .as_array()
        .expect("warnings array present");
    assert!(
        warnings.iter().any(|w| w["machine"] == "alpha"),
        "expected warning for offline machine alpha: {degraded_json}"
    );

    let mls_offline = local_sb
        .command(wells_bin())
        .args(["machine", "ls", "--json"])
        .output()
        .expect("wells machine ls --json while offline");
    assert!(mls_offline.status.success());
    let mls_json: Value = serde_json::from_slice(&mls_offline.stdout).expect("machine ls JSON");
    assert_eq!(
        mls_json["machines"][0]["health"]["state"].as_str(),
        Some("offline")
    );

    // 3. Restart remote daemon #2 on the same socket -> monitor reconnects back to Online.
    let remote_server_2 = DaemonServer::bind(remote_paths)
        .await
        .expect("bind remote daemon #2");
    let shutdown_2 = remote_server_2.shutdown_handle();
    let task_2 = tokio::spawn(async move { remote_server_2.run().await });

    tokio::time::timeout(
        Duration::from_secs(3),
        health_rx.wait_for(|h| h.is_online()),
    )
    .await
    .expect("timeout waiting for reconnect Online")
    .expect("health channel open");

    monitor.shutdown().await;
    shutdown_2.trigger();
    task_2
        .await
        .expect("join remote daemon #2")
        .expect("clean shutdown #2");

    stop_daemon_cli(&local_sb);
    local_sb.assert_no_leaks().expect("no local leaks");
}

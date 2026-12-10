use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use wells_core::{
    DaemonServer, ENV_WELLS_SSH_BIN, ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS,
    ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, ENV_WELLS_TUNNEL_HEALTH_MS, MachineHealth,
    MachineTunnelHandle, ReconnectBackoff, RuntimePaths, stop_machine_tunnel,
};
use wells_test_harness::{PtyTestDriver, TestSandbox, wait_until};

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
        .env(ENV_WELLS_SSH_BIN, "/usr/bin/false")
        .env(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, "200")
        .env(ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS, "500")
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

    // Stop any background tunnel supervisor spawned during the degraded `ls` before restarting
    // the direct test daemon on the same socket.
    let _ = stop_machine_tunnel(&sandbox_paths(&local_sb), "alpha", Duration::from_secs(2)).await;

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

    let _ = stop_machine_tunnel(&sandbox_paths(&local_sb), "alpha", Duration::from_secs(2)).await;
    stop_daemon_cli(&local_sb);
    local_sb.assert_no_leaks().expect("no local leaks");
}

/// Writes an offline Python3 stub `ssh` executable inside `dir` that implements real
/// `-N -L <local.sock>:<remote.sock>` Unix domain socket forwarding without touching `~/.ssh`
/// or opening any network connection.
fn write_stub_ssh(dir: &Path) -> PathBuf {
    let script_path = dir.join("stub_ssh.py");
    let script = r#"#!/usr/bin/env python3
import os
import select
import signal
import socket
import sys
import threading

log_file = os.environ.get("STUB_SSH_LOG")
pid_file = os.environ.get("STUB_SSH_PID_FILE")
fail_once_file = os.environ.get("STUB_SSH_FAIL_ONCE")

args = sys.argv[1:]
if log_file:
    with open(log_file, "a", encoding="utf-8") as fh:
        fh.write(f"PID={os.getpid()} ARGS={' '.join(args)}\n")

forward = None
host = args[-1] if args else ""
i = 0
while i < len(args):
    if args[i] == "-L" and i + 1 < len(args):
        forward = args[i + 1]
        i += 2
    else:
        i += 1

if not forward or ":" not in forward or "offline" in host:
    sys.exit(255)

local_sock, remote_sock = forward.split(":", 1)

if not os.path.exists(remote_sock):
    sys.exit(255)

if fail_once_file and os.path.exists(fail_once_file):
    try:
        os.unlink(fail_once_file)
    except FileNotFoundError:
        pass
    sys.exit(255)

if pid_file:
    tmp = f"{pid_file}.{os.getpid()}.tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(f"{os.getpid()}\n")
    os.replace(tmp, pid_file)

server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
server.bind(local_sock)
server.listen(32)
server.settimeout(0.2)

stop_event = threading.Event()

def handle_signal(_signum, _frame):
    stop_event.set()

signal.signal(signal.SIGTERM, handle_signal)
signal.signal(signal.SIGINT, handle_signal)

def relay(src, dst):
    try:
        while not stop_event.is_set():
            data = src.recv(4096)
            if not data:
                break
            dst.sendall(data)
    except OSError:
        pass
    finally:
        try:
            dst.shutdown(socket.SHUT_WR)
        except OSError:
            pass

def bridge(client_sock):
    upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        upstream.connect(remote_sock)
    except OSError:
        client_sock.close()
        upstream.close()
        return
    t1 = threading.Thread(target=relay, args=(client_sock, upstream), daemon=True)
    t2 = threading.Thread(target=relay, args=(upstream, client_sock), daemon=True)
    t1.start()
    t2.start()
    t1.join()
    t2.join()
    client_sock.close()
    upstream.close()

try:
    while not stop_event.is_set():
        rlist, _, _ = select.select([server], [], [], 0.2)
        if not rlist:
            continue
        try:
            conn, _ = server.accept()
        except OSError:
            continue
        threading.Thread(target=bridge, args=(conn,), daemon=True).start()
finally:
    server.close()
    try:
        os.unlink(local_sock)
    except OSError:
        pass
"#;
    fs::write(&script_path, script).expect("write stub_ssh.py");
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
        .expect("chmod +x stub_ssh.py");
    script_path
}

#[tokio::test]
async fn transparent_ssh_forwarding_auto_launches_reconnects_and_guards_h1_m1() {
    let mut local_sb = TestSandbox::new().expect("create local sandbox");
    let mut remote_sb = TestSandbox::new().expect("create remote sandbox");

    start_daemon_cli(&mut local_sb);
    start_daemon_cli(&mut remote_sb);

    // Spawn a colon-named session on local daemon (tests M1 fallback) and a worker on remote daemon.
    let local_agent = local_sb
        .mock_agents()
        .write_interactive_echo("local_colon_agent.sh")
        .expect("write local colon agent");
    let remote_agent = remote_sb
        .mock_agents()
        .write_interactive_echo("remote_ssh_agent.sh")
        .expect("write remote agent");

    for (sb, name, script) in [
        (&local_sb, "ns:local-worker", &local_agent),
        (&remote_sb, "remote-worker", &remote_agent),
    ] {
        let out = sb
            .command(wells_bin())
            .args(["run", "--bg", "--name", name, "--"])
            .arg(script)
            .output()
            .expect("spawn agent");
        assert!(
            out.status.success(),
            "spawn {name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let wait_out = sb
            .command(wells_bin())
            .args(["wait", name, "--state", "blocked", "--timeout", "5"])
            .output()
            .expect("wait blocked");
        assert!(wait_out.status.success());
    }

    let stub_ssh = write_stub_ssh(local_sb.root_dir());
    let stub_log = local_sb.root_dir().join("stub_ssh.log");
    let stub_pid_file = local_sb.root_dir().join("stub_ssh.pid");
    let fail_once_file = local_sb.root_dir().join("fail_once");
    fs::write(&fail_once_file, "1").expect("arm fail_once");

    // Register `gpu` with default local_socket (does NOT exist yet!) pointing at remote_sb's socket,
    // plus an `offline-box` machine that always fails SSH.
    let add_gpu = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@gpu.example",
            "--name",
            "gpu",
            "--remote-socket",
            &remote_sb.socket_path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("machine add gpu");
    assert!(
        add_gpu.status.success(),
        "machine add gpu failed: {}",
        String::from_utf8_lossy(&add_gpu.stderr)
    );
    let add_gpu_json: Value = serde_json::from_slice(&add_gpu.stdout).expect("gpu add JSON");
    let gpu_local_socket = PathBuf::from(
        add_gpu_json["machine"]["local_socket"]
            .as_str()
            .expect("gpu local_socket"),
    );
    assert!(
        !gpu_local_socket.exists(),
        "default forwarded socket must not exist before transparent launch"
    );

    let add_offline = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@offline.example",
            "--name",
            "offline-box",
            "--remote-socket",
            "/tmp/nonexistent-wells-remote/daemon.sock",
        ])
        .output()
        .expect("machine add offline-box");
    assert!(add_offline.status.success());

    let stub_env = |mut cmd: std::process::Command| -> std::process::Command {
        cmd.env(ENV_WELLS_SSH_BIN, &stub_ssh)
            .env("STUB_SSH_LOG", &stub_log)
            .env("STUB_SSH_PID_FILE", &stub_pid_file)
            .env("STUB_SSH_FAIL_ONCE", &fail_once_file)
            .env(ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS, "30")
            .env(ENV_WELLS_TUNNEL_HEALTH_MS, "30")
            .env(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, "3000");
        cmd
    };

    // 1. `wells ls --json` transparently spawns ssh -N -L (riding through fail_once via backoff),
    //    aggregates `local` + `gpu`, and records `offline-box` as a non-fatal warning.
    let ls_out = stub_env(local_sb.command(wells_bin()))
        .env(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, "1200")
        .args(["ls", "--json"])
        .output()
        .expect("wells ls --json with transparent ssh");
    assert!(
        ls_out.status.success(),
        "wells ls failed: stderr={}",
        String::from_utf8_lossy(&ls_out.stderr)
    );
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("parse ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert!(
        sessions
            .iter()
            .any(|s| s["machine"] == "local" && s["name"] == "ns:local-worker"),
        "missing local colon-named session: {ls_json}"
    );
    assert!(
        sessions
            .iter()
            .any(|s| s["machine"] == "gpu" && s["name"] == "remote-worker"),
        "missing transparently forwarded gpu session: {ls_json}"
    );
    let warnings = ls_json["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|w| w["machine"] == "offline-box"),
        "expected offline-box warning: {ls_json}"
    );

    // Verify stub_ssh actually received `-N`, `-L <local>:<remote>`, `-- dev@gpu.example`,
    // and retried after the initial failure.
    let log_text = fs::read_to_string(&stub_log).expect("read stub_ssh.log");
    let expected_forward = format!(
        "-L {}:{}",
        gpu_local_socket.display(),
        remote_sb.socket_path().display()
    );
    let gpu_attempts = log_text
        .lines()
        .filter(|line| line.contains(&expected_forward) && line.contains("-- dev@gpu.example"))
        .count();
    assert!(
        gpu_attempts >= 2,
        "expected >=2 ssh attempts (initial fail + backoff retry), got {gpu_attempts}:\n{log_text}"
    );

    // 2. M1: unregistered colon prefix `ns:local-worker` routes to the local session verbatim.
    let send_local_colon = stub_env(local_sb.command(wells_bin()))
        .args(["send", "ns:local-worker", "hello-local-colon"])
        .output()
        .expect("send ns:local-worker");
    assert!(
        send_local_colon.status.success(),
        "send ns:local-worker failed: {}",
        String::from_utf8_lossy(&send_local_colon.stderr)
    );
    let wait_local_colon = stub_env(local_sb.command(wells_bin()))
        .args([
            "wait",
            "ns:local-worker",
            "--state",
            "blocked",
            "--timeout",
            "5",
        ])
        .output()
        .expect("wait ns:local-worker");
    assert!(wait_local_colon.status.success());
    let read_local_colon = stub_env(local_sb.command(wells_bin()))
        .args(["read", "ns:local-worker"])
        .output()
        .expect("read ns:local-worker");
    assert!(read_local_colon.status.success());
    assert!(
        String::from_utf8_lossy(&read_local_colon.stdout).contains("ECHO:hello-local-colon"),
        "unexpected local colon read: {}",
        String::from_utf8_lossy(&read_local_colon.stdout)
    );

    // 3. `wells send`, `wells read`, and interactive `wells attach` over the stub_ssh tunnel.
    let send_gpu = stub_env(local_sb.command(wells_bin()))
        .args(["send", "gpu:remote-worker", "hello-via-ssh"])
        .output()
        .expect("send gpu:remote-worker");
    assert!(
        send_gpu.status.success(),
        "send gpu failed: {}",
        String::from_utf8_lossy(&send_gpu.stderr)
    );
    let wait_gpu = stub_env(local_sb.command(wells_bin()))
        .args([
            "wait",
            "gpu:remote-worker",
            "--state",
            "blocked",
            "--timeout",
            "5",
        ])
        .output()
        .expect("wait gpu:remote-worker");
    assert!(wait_gpu.status.success());
    let read_gpu = stub_env(local_sb.command(wells_bin()))
        .args(["read", "gpu:remote-worker"])
        .output()
        .expect("read gpu:remote-worker");
    assert!(read_gpu.status.success());
    assert!(
        String::from_utf8_lossy(&read_gpu.stdout).contains("ECHO:hello-via-ssh"),
        "unexpected gpu read: {}",
        String::from_utf8_lossy(&read_gpu.stdout)
    );

    let mut attach_env = local_sb.env_vars();
    attach_env.insert(ENV_WELLS_SSH_BIN.to_owned(), stub_ssh.display().to_string());
    let mut pty = PtyTestDriver::spawn(
        wells_bin(),
        &["attach", "gpu:remote-worker"],
        &attach_env,
        80,
        24,
    )
    .expect("spawn wells attach gpu:remote-worker");
    pty.wait_for_output("ECHO:hello-via-ssh", Duration::from_secs(3))
        .expect("replay over ssh tunnel");
    pty.write_line("attached-over-ssh")
        .expect("write attach line");
    pty.wait_for_output("ECHO:attached-over-ssh", Duration::from_secs(3))
        .expect("live echo over ssh tunnel");
    pty.send_ctrl_backslash().expect("detach Ctrl+\\");
    assert!(
        pty.wait_exit(Duration::from_secs(3))
            .expect("wait attach exit")
            .success()
    );

    // 4. Kill stub_ssh with SIGKILL -> background supervisor automatically reconnects!
    let first_ssh_pid: u32 = fs::read_to_string(&stub_pid_file)
        .expect("read initial stub_ssh pid")
        .trim()
        .parse()
        .expect("parse pid");
    unsafe {
        libc::kill(first_ssh_pid as libc::pid_t, libc::SIGKILL);
    }

    let restarted_pid = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(25),
        "stub_ssh supervisor automatic reconnect with new PID",
        || async {
            let pid_text = fs::read_to_string(&stub_pid_file).ok()?;
            let pid: u32 = pid_text.trim().parse().ok()?;
            if pid != first_ssh_pid
                && wells_test_harness::is_process_alive(pid)
                && matches!(
                    wells_core::probe_daemon(&gpu_local_socket, Duration::from_millis(200)).await,
                    Ok(Some(_))
                )
            {
                Some(pid)
            } else {
                None
            }
        },
    )
    .await
    .expect("supervisor must reconnect stub_ssh automatically");
    assert_ne!(restarted_pid, first_ssh_pid);

    let send_after = stub_env(local_sb.command(wells_bin()))
        .args(["send", "gpu:remote-worker", "after-reconnect"])
        .output()
        .expect("send after reconnect");
    assert!(send_after.status.success());
    let wait_after = stub_env(local_sb.command(wells_bin()))
        .args([
            "wait",
            "gpu:remote-worker",
            "--state",
            "blocked",
            "--timeout",
            "5",
        ])
        .output()
        .expect("wait after reconnect");
    assert!(wait_after.status.success());

    // 5. Transparent launch directly from `wells read` when no tunnel is running yet.
    let rm_gpu = local_sb
        .command(wells_bin())
        .args(["machine", "rm", "gpu"])
        .output()
        .expect("rm gpu to stop supervisor");
    assert!(rm_gpu.status.success());
    assert!(
        !gpu_local_socket.exists(),
        "gpu local socket should be cleaned up when tunnel supervisor shuts down"
    );

    let readd_gpu = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@gpu.example",
            "--name",
            "gpu",
            "--remote-socket",
            &remote_sb.socket_path().display().to_string(),
        ])
        .output()
        .expect("re-add gpu");
    assert!(readd_gpu.status.success());

    let read_direct = stub_env(local_sb.command(wells_bin()))
        .args(["read", "gpu:remote-worker"])
        .output()
        .expect("direct wells read triggering transparent ssh");
    assert!(
        read_direct.status.success(),
        "direct wells read failed: {}",
        String::from_utf8_lossy(&read_direct.stderr)
    );
    assert!(
        String::from_utf8_lossy(&read_direct.stdout).contains("ECHO:after-reconnect"),
        "direct read did not return reconnected session output"
    );

    // 6. H1 / M2 / M3 CLI safety checks.
    // Cannot add machine pointing at local daemon socket.
    let bad_daemon_sock = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@bad.example",
            "--name",
            "bad-daemon",
            "--local-socket",
            &local_sb.socket_path().display().to_string(),
        ])
        .output()
        .expect("add bad-daemon");
    assert!(!bad_daemon_sock.status.success());

    // Cannot reuse another machine's local socket.
    let bad_dup_sock = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@bad.example",
            "--name",
            "bad-dup",
            "--local-socket",
            &gpu_local_socket.display().to_string(),
        ])
        .output()
        .expect("add bad-dup");
    assert!(!bad_dup_sock.status.success());

    // Cannot use relative local socket, colon in remote socket, or unsafe SSH host.
    for args in [
        vec![
            "machine",
            "add",
            "dev@bad.example",
            "--name",
            "bad-rel",
            "--local-socket",
            "rel.sock",
        ],
        vec![
            "machine",
            "add",
            "dev@bad.example",
            "--name",
            "bad-colon",
            "--remote-socket",
            "10.0.0.5:6379",
        ],
        vec![
            "machine",
            "add",
            "dev@-oProxyCommand=evil",
            "--name",
            "bad-host",
        ],
    ] {
        let out = local_sb
            .command(wells_bin())
            .args(&args)
            .output()
            .expect("invalid add");
        assert!(!out.status.success(), "expected failure for args {args:?}");
    }

    // Non-socket regular file at `local_socket` MUST NOT be removed by `wells machine connect`.
    let guard_path = local_sb.root_dir().join("m-guard.sock");
    let add_guard = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@guard.example",
            "--name",
            "guard",
            "--local-socket",
            &guard_path.display().to_string(),
        ])
        .output()
        .expect("add guard");
    assert!(add_guard.status.success());
    fs::write(&guard_path, b"do-not-delete").expect("create regular file at guard_path");

    let connect_guard = stub_env(local_sb.command(wells_bin()))
        .args(["machine", "connect", "guard"])
        .output()
        .expect("connect guard over regular file");
    assert!(
        !connect_guard.status.success(),
        "connect must fail when local_socket is a regular file"
    );
    assert_eq!(
        fs::read(&guard_path).expect("regular file must still exist"),
        b"do-not-delete"
    );

    // 7. Clean teardown of all machines (stops background tunnel supervisors) and daemons.
    for alias in ["gpu", "offline-box", "guard"] {
        let out = local_sb
            .command(wells_bin())
            .args(["machine", "rm", alias])
            .output()
            .expect("rm machine");
        assert!(out.status.success(), "rm {alias} failed");
    }

    stop_daemon_cli(&local_sb);
    stop_daemon_cli(&remote_sb);
    local_sb.assert_no_leaks().expect("no local leaks");
    remote_sb.assert_no_leaks().expect("no remote leaks");
}

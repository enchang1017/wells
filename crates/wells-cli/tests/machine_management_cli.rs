use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::watch;
use wells_core::{
    BINARY_VERSION, ENV_WELLS_SSH_BIN, ENV_WELLS_SSH_CONFIG, ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS,
    ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, ENV_WELLS_TUNNEL_HEALTH_MS, PROTOCOL_VERSION,
};
use wells_test_harness::{TestSandbox, is_process_alive, wait_until};

fn wells_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wells"))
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

/// Writes an offline Python3 stub `ssh` executable supporting:
/// - `-N -L <local.sock>:<remote.sock>` real Unix domain socket forwarding
/// - Host-based failure simulations (`offline.*`, `changed.*`, `authfail.*`, `slow.*`)
/// - Remote command probes (`true`, `wells --version`, and mock upgrade commands)
/// - Full argument logging (`MOCK_SSH_LOG`) for security/assertion checks
///
/// Zero real network access and never touches `~/.ssh`.
fn write_mock_ssh(dir: &Path) -> PathBuf {
    let script_path = dir.join("mock_ssh.py");
    let script = r#"#!/usr/bin/env python3
import os
import select
import signal
import socket
import subprocess
import sys
import threading
import time

args = sys.argv[1:]
log_file = os.environ.get("MOCK_SSH_LOG")
if log_file:
    with open(log_file, "a", encoding="utf-8") as fh:
        fh.write(f"PID={os.getpid()} ARGS={' '.join(args)}\n")

# Parse `-L`, `-N`, `-- <host> [remote_cmd...]`
forward = None
host = ""
remote_cmd = []
i = 0
after_sep = False
while i < len(args):
    if after_sep:
        if not host:
            host = args[i]
        else:
            remote_cmd.append(args[i])
        i += 1
        continue
    if args[i] == "--":
        after_sep = True
        i += 1
    elif args[i] == "-L" and i + 1 < len(args):
        forward = args[i + 1]
        i += 2
    elif args[i] in ("-o", "-p", "-i", "-J", "-F") and i + 1 < len(args):
        i += 2
    else:
        i += 1

if not host and args:
    host = args[-1]

if "changed" in host:
    sys.stderr.write(
        "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n"
        "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n"
        "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n"
        "IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\n"
        "The fingerprint for the ED25519 key sent by the remote host is\n"
        "SHA256:TestFingerprint1234567890abcdef.\n"
        "Offending ED25519 key in /tmp/fake_known_hosts:12\n"
        "Host key verification failed.\n"
    )
    sys.exit(255)

if "offline" in host:
    sys.stderr.write(f"ssh: connect to host {host} port 22: Connection refused\n")
    sys.exit(255)

if "authfail" in host:
    sys.stderr.write(f"{host}: Permission denied (publickey,password).\n")
    sys.exit(255)

if "slow" in host:
    slow_pid_file = os.environ.get("MOCK_SSH_SLOW_PID")
    # Spawn a child process inside the same process group to verify process-group cleanup.
    sleeper = subprocess.Popen(["sleep", "60"])
    if slow_pid_file:
        tmp = f"{slow_pid_file}.{os.getpid()}.tmp"
        with open(tmp, "w", encoding="utf-8") as fh:
            fh.write(f"{os.getpid()} {sleeper.pid}\n")
        os.replace(tmp, slow_pid_file)
    try:
        while True:
            time.sleep(0.2)
    finally:
        try:
            sleeper.terminate()
        except OSError:
            pass

# Non-forwarding remote command execution (login probe, version probe, upgrade).
if not forward:
    cmd_str = " ".join(remote_cmd).strip()
    if cmd_str == "true" or not cmd_str:
        sys.exit(0)
    if cmd_str == "wells --version":
        ver_file = os.environ.get("MOCK_REMOTE_VERSION_FILE")
        if ver_file and os.path.exists(ver_file):
            with open(ver_file, "r", encoding="utf-8") as fh:
                parts = fh.read().strip().split()
            cli_ver = parts[2] if len(parts) >= 3 and parts[2] != "-" else (parts[1] if len(parts) >= 2 else "0.0.9")
            sys.stdout.write(f"wells {cli_ver}\n")
        else:
            sys.stdout.write("wells 0.1.0\n")
        sys.exit(0)
    if cmd_str == "upgrade-wells-mock":
        ver_file = os.environ.get("MOCK_REMOTE_VERSION_FILE")
        target_ver = os.environ.get("MOCK_UPGRADE_TARGET_VERSION", "")
        if ver_file and target_ver:
            with open(ver_file, "w", encoding="utf-8") as fh:
                fh.write(target_ver + "\n")
            sys.stdout.write("upgraded mock remote daemon\n")
            sys.exit(0)
        sys.stderr.write("mock upgrade missing target version\n")
        sys.exit(1)
    if cmd_str == "upgrade-fail-mock":
        sys.stderr.write("remote package mirror unreachable\n")
        sys.exit(1)
    sys.exit(0)

# Unix domain socket forwarding (`-N -L <local.sock>:<remote.sock>`).
if ":" not in forward:
    sys.exit(255)
local_sock, remote_sock = forward.split(":", 1)
if not os.path.exists(remote_sock):
    sys.stderr.write(f"remote socket missing: {remote_sock}\n")
    sys.exit(255)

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
    fs::write(&script_path, script).expect("write mock_ssh.py");
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
        .expect("chmod +x mock_ssh.py");
    script_path
}

#[test]
fn ssh_config_discover_add_from_ssh_and_rename() {
    let mut sb = TestSandbox::new().expect("create sandbox");
    let ssh_dir = sb.root_dir().join("ssh");
    let conf_d = ssh_dir.join("conf.d");
    fs::create_dir_all(&conf_d).expect("create ssh/conf.d");

    let ssh_config = ssh_dir.join("config");
    fs::write(
        &ssh_config,
        r#"
Include conf.d/*.conf

Host *
    ServerAliveInterval 60

Host gpu-a100 *.wildcard !negated
    HostName 10.42.0.10
    User mlops
    Port 2222
    IdentityFile "~/.ssh/id_a100"
    ProxyJump bastion.internal
"#,
    )
    .expect("write ssh_config");

    fs::write(
        conf_d.join("extra.conf"),
        r#"
Host build-mac
    HostName=build-mac.lan
    User=ci
    Port=2200
"#,
    )
    .expect("write extra.conf");

    // 1. Discover via explicit `--ssh-config` flag.
    let discover_out = sb
        .command(wells_bin())
        .args([
            "machine",
            "discover",
            "--ssh-config",
            &ssh_config.display().to_string(),
            "--json",
        ])
        .output()
        .expect("wells machine discover --json");
    assert!(
        discover_out.status.success(),
        "discover failed: {}",
        String::from_utf8_lossy(&discover_out.stderr)
    );
    let disc_json: Value =
        serde_json::from_slice(&discover_out.stdout).expect("parse discover JSON");
    let hosts = disc_json["hosts"].as_array().expect("hosts array");
    assert_eq!(
        hosts.len(),
        2,
        "expected build-mac and gpu-a100: {disc_json}"
    );
    assert_eq!(hosts[0]["alias"], "build-mac");
    assert_eq!(hosts[0]["registered"], false);
    assert_eq!(hosts[1]["alias"], "gpu-a100");
    assert_eq!(hosts[1]["host_name"], "10.42.0.10");
    assert_eq!(hosts[1]["user"], "mlops");
    assert_eq!(hosts[1]["port"], 2222);
    assert_eq!(hosts[1]["proxy_jump"], "bastion.internal");

    // 2. Add directly from SSH config using `WELLS_SSH_CONFIG` env override.
    let add_out = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_CONFIG, &ssh_config)
        .args(["machine", "add", "--from-ssh", "gpu-a100", "--json"])
        .output()
        .expect("wells machine add --from-ssh");
    assert!(
        add_out.status.success(),
        "add --from-ssh failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_json: Value = serde_json::from_slice(&add_out.stdout).expect("parse add JSON");
    assert_eq!(add_json["machine"]["alias"], "gpu-a100");
    assert_eq!(add_json["machine"]["host"], "mlops@10.42.0.10");
    assert_eq!(add_json["machine"]["port"], 2222);
    let extra_args = add_json["machine"]["extra_ssh_args"]
        .as_array()
        .expect("extra_ssh_args");
    assert_eq!(extra_args[0], "-J");
    assert_eq!(extra_args[1], "bastion.internal");
    assert_eq!(extra_args[2], "-i");
    assert_eq!(extra_args[3], "~/.ssh/id_a100");

    // Subsequent discover marks gpu-a100 as registered.
    let discover_after = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_CONFIG, &ssh_config)
        .args(["machine", "discover", "--json"])
        .output()
        .expect("discover after add");
    assert!(discover_after.status.success());
    let after_json: Value = serde_json::from_slice(&discover_after.stdout).expect("discover JSON");
    let gpu_entry = after_json["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["alias"] == "gpu-a100")
        .expect("gpu-a100 entry");
    assert_eq!(gpu_entry["registered"], true);
    assert_eq!(gpu_entry["registered_alias"], "gpu-a100");

    // 3. Rename `gpu-a100` -> `gpu-prod` and verify persistence + field preservation.
    let rename_out = sb
        .command(wells_bin())
        .args(["machine", "rename", "gpu-a100", "gpu-prod", "--json"])
        .output()
        .expect("wells machine rename");
    assert!(
        rename_out.status.success(),
        "rename failed: {}",
        String::from_utf8_lossy(&rename_out.stderr)
    );
    let rename_json: Value = serde_json::from_slice(&rename_out.stdout).expect("rename JSON");
    assert_eq!(rename_json["old_alias"], "gpu-a100");
    assert_eq!(rename_json["new_alias"], "gpu-prod");
    assert_eq!(rename_json["local_socket_changed"], true);
    assert_eq!(rename_json["machine"]["host"], "mlops@10.42.0.10");
    assert_eq!(rename_json["machine"]["port"], 2222);
    assert!(
        rename_json["machine"]["local_socket"]
            .as_str()
            .unwrap()
            .ends_with("m-gpu-prod.sock")
    );

    // Invalid renames (reserved `local`, missing source) fail cleanly without corrupting registry.
    let bad_local = sb
        .command(wells_bin())
        .args(["machine", "rename", "gpu-prod", "local"])
        .output()
        .expect("rename to local");
    assert!(!bad_local.status.success());

    let bad_missing = sb
        .command(wells_bin())
        .args(["machine", "rename", "gpu-a100", "other"])
        .output()
        .expect("rename old alias");
    assert!(!bad_missing.status.success());

    let ls_out = sb
        .command(wells_bin())
        .args(["machine", "ls", "--json"])
        .output()
        .expect("machine ls");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    let machines = ls_json["machines"].as_array().unwrap();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0]["alias"], "gpu-prod");
    assert_eq!(machines[0]["host"], "mlops@10.42.0.10");
    assert_eq!(machines[0]["port"], 2222);

    sb.assert_no_leaks().expect("no leaks");
}

#[test]
fn offline_and_host_key_changed_machines_are_classified_and_never_auto_accepted() {
    let mut sb = TestSandbox::new().expect("create sandbox");
    let mock_ssh = write_mock_ssh(sb.root_dir());
    let ssh_log = sb.root_dir().join("mock_ssh.log");

    for (host, alias) in [
        ("dev@offline.example", "offline-box"),
        ("dev@changed.example", "changed-box"),
        ("dev@authfail.example", "auth-box"),
    ] {
        let out = sb
            .command(wells_bin())
            .args(["machine", "add", host, "--name", alias])
            .output()
            .expect("add machine");
        assert!(out.status.success(), "add {alias} failed");
    }

    // 1. Offline machine -> login reports `offline`, check reports `unreachable`.
    let offline_login = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args([
            "machine",
            "login",
            "offline-box",
            "--timeout",
            "3",
            "--json",
        ])
        .output()
        .expect("login offline-box");
    assert!(!offline_login.status.success());
    let offline_login_json: Value =
        serde_json::from_slice(&offline_login.stdout).expect("offline login JSON");
    assert_eq!(offline_login_json["status"], "offline");
    assert!(
        offline_login_json["message"]
            .as_str()
            .unwrap()
            .contains("Connection refused")
    );

    let offline_check = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args([
            "machine",
            "check",
            "offline-box",
            "--timeout",
            "3",
            "--json",
        ])
        .output()
        .expect("check offline-box");
    assert!(!offline_check.status.success());
    let offline_check_json: Value =
        serde_json::from_slice(&offline_check.stdout).expect("offline check JSON");
    assert_eq!(offline_check_json["status"], "unreachable");

    // 2. Auth failure -> login reports `auth_required`.
    let auth_login = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args(["machine", "login", "auth-box", "--timeout", "3", "--json"])
        .output()
        .expect("login auth-box");
    assert!(!auth_login.status.success());
    let auth_json: Value = serde_json::from_slice(&auth_login.stdout).expect("auth login JSON");
    assert_eq!(auth_json["status"], "auth_required");

    // 3. Host key changed -> login, check, and upgrade all classify `host_key_changed` and refuse!
    let changed_login = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args([
            "machine",
            "login",
            "changed-box",
            "--timeout",
            "3",
            "--json",
        ])
        .output()
        .expect("login changed-box");
    assert!(!changed_login.status.success());
    let changed_login_json: Value =
        serde_json::from_slice(&changed_login.stdout).expect("changed login JSON");
    assert_eq!(changed_login_json["status"], "host_key_changed");
    assert_eq!(
        changed_login_json["fingerprint_hint"],
        "SHA256:TestFingerprint1234567890abcdef"
    );

    let changed_check = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args([
            "machine",
            "check",
            "changed-box",
            "--timeout",
            "3",
            "--json",
        ])
        .output()
        .expect("check changed-box");
    assert!(!changed_check.status.success());
    let changed_check_json: Value =
        serde_json::from_slice(&changed_check.stdout).expect("changed check JSON");
    assert_eq!(changed_check_json["status"], "host_key_changed");
    assert_eq!(
        changed_check_json["fingerprint_hint"],
        "SHA256:TestFingerprint1234567890abcdef"
    );

    let changed_upgrade = sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_LOG", &ssh_log)
        .args([
            "machine",
            "upgrade",
            "changed-box",
            "--upgrade-cmd",
            "upgrade-wells-mock",
            "--timeout",
            "3",
            "--json",
        ])
        .output()
        .expect("upgrade changed-box");
    assert!(!changed_upgrade.status.success());
    let changed_upgrade_json: Value =
        serde_json::from_slice(&changed_upgrade.stdout).expect("changed upgrade JSON");
    assert_eq!(changed_upgrade_json["outcome"], "refused_host_key_changed");

    // Verify `StrictHostKeyChecking=no` and `UserKnownHostsFile` were NEVER passed to mock_ssh,
    // and `upgrade-wells-mock` was NEVER executed against `changed-box`.
    let log_text = fs::read_to_string(&ssh_log).expect("read mock_ssh.log");
    assert!(
        !log_text.contains("StrictHostKeyChecking=no"),
        "must never disable strict host key checking:\n{log_text}"
    );
    assert!(
        !log_text.contains("UserKnownHostsFile"),
        "must never bypass known_hosts:\n{log_text}"
    );
    assert!(
        !log_text.contains("upgrade-wells-mock"),
        "must never run upgrade command when host key changed:\n{log_text}"
    );

    sb.assert_no_leaks().expect("no leaks");
}

#[tokio::test]
async fn login_cancelled_leaves_zero_orphan_ssh_processes_and_intact_config() {
    let mut sb = TestSandbox::new().expect("create sandbox");
    let mock_ssh = write_mock_ssh(sb.root_dir());
    let slow_pid_file = sb.root_dir().join("slow_ssh.pid");

    let add_out = sb
        .command(wells_bin())
        .args(["machine", "add", "dev@slow.example", "--name", "slow-box"])
        .output()
        .expect("add slow-box");
    assert!(add_out.status.success());

    let child = Command::new(wells_bin())
        .envs(sb.env_vars())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env("MOCK_SSH_SLOW_PID", &slow_pid_file)
        .args(["machine", "login", "slow-box", "--timeout", "30", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wells machine login slow-box");

    // Wait reactively until mock_ssh and its descendant sleep process are both alive.
    let (ssh_pid, descendant_pid) = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "mock_ssh slow login process started",
        || async {
            let text = fs::read_to_string(&slow_pid_file).ok()?;
            let mut parts = text.split_whitespace();
            let p1: u32 = parts.next()?.parse().ok()?;
            let p2: u32 = parts.next()?.parse().ok()?;
            if is_process_alive(p1) && is_process_alive(p2) {
                Some((p1, p2))
            } else {
                None
            }
        },
    )
    .await
    .expect("wait for slow mock_ssh to start");

    // Cancel login via SIGINT!
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }

    let output = child.wait_with_output().expect("wait cancelled login");
    assert_eq!(
        output.status.code(),
        Some(130),
        "expected exit code 130 on SIGINT cancel, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("parse cancelled login JSON");
    assert_eq!(report["status"], "cancelled");

    // Both mock_ssh AND its descendant child must be terminated (zero orphans).
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "mock_ssh and descendant process terminated",
        || async {
            if !is_process_alive(ssh_pid) && !is_process_alive(descendant_pid) {
                Some(())
            } else {
                None
            }
        },
    )
    .await
    .expect("zero orphan ssh processes after cancel");

    // Machine registry must remain completely intact.
    let ls_out = sb
        .command(wells_bin())
        .args(["machine", "ls", "--json"])
        .output()
        .expect("machine ls after cancel");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    let machines = ls_json["machines"].as_array().unwrap();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0]["alias"], "slow-box");

    sb.assert_no_leaks().expect("no leaks");
}

/// Spawns a minimal in-process Unix Domain Socket JSON-RPC server answering `server.status`
/// using the version tuple persisted in `version_file` (`<protocol> <server> <binary_or_dash>`).
fn spawn_mock_version_daemon(
    socket_path: PathBuf,
    version_file: PathBuf,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let sock_for_resp = socket_path.display().to_string();
    let task = tokio::spawn(async move {
        let listener = UnixListener::bind(&socket_path).expect("bind mock version daemon");
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    let Ok((stream, _)) = accept_res else { break; };
                    let ver_path = version_file.clone();
                    let sock_str = sock_for_resp.clone();
                    tokio::spawn(async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut lines = BufReader::new(reader).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let Ok(req) = serde_json::from_str::<Value>(&line) else {
                                continue;
                            };
                            let id = req.get("id").cloned().unwrap_or(Value::Null);
                            let raw = fs::read_to_string(&ver_path).unwrap_or_default();
                            let parts: Vec<&str> = raw.split_whitespace().collect();
                            let proto = parts.first().copied().unwrap_or(PROTOCOL_VERSION);
                            let server_v = parts.get(1).copied().unwrap_or("0.0.9");
                            let bin_v = match parts.get(2).copied() {
                                Some("-") | None => "",
                                Some(v) => v,
                            };
                            let resp = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocol_version": proto,
                                    "server_version": server_v,
                                    "binary_version": bin_v,
                                    "pid": std::process::id(),
                                    "uptime_ms": 1234,
                                    "session_count": 0,
                                    "running_session_count": 0,
                                    "socket_path": sock_str,
                                }
                            });
                            let mut bytes = serde_json::to_vec(&resp).unwrap();
                            bytes.push(b'\n');
                            if writer.write_all(&bytes).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            }
        }
        let _ = fs::remove_file(&socket_path);
    });
    (shutdown_tx, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compatibility_check_dry_run_and_remote_upgrade_reverification() {
    let mut local_sb = TestSandbox::new().expect("create local sandbox");
    let mut remote_sb = TestSandbox::new().expect("create remote sandbox");

    let version_file = remote_sb.root_dir().join("remote_version.txt");
    // Simulate a legacy outdated remote daemon (empty binary_version -> falls back to server_version 0.0.9).
    fs::write(&version_file, format!("{PROTOCOL_VERSION} 0.0.9 -\n"))
        .expect("write initial outdated version");

    let remote_sock = remote_sb.socket_path().to_path_buf();
    let (mock_shutdown, mock_task) =
        spawn_mock_version_daemon(remote_sock.clone(), version_file.clone());

    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(15),
        "mock version daemon socket ready",
        || async { remote_sock.exists().then_some(()) },
    )
    .await
    .expect("mock daemon bound");

    let mock_ssh = write_mock_ssh(local_sb.root_dir());
    let target_version_line = format!("{PROTOCOL_VERSION} {BINARY_VERSION} {BINARY_VERSION}");

    let add_out = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@upgrade-box.example",
            "--name",
            "upgradable",
            "--remote-socket",
            &remote_sock.display().to_string(),
        ])
        .output()
        .expect("add upgradable");
    assert!(add_out.status.success());

    let run_cli = |args: &[&str]| -> std::process::Output {
        local_sb
            .command(wells_bin())
            .env(ENV_WELLS_SSH_BIN, &mock_ssh)
            .env("MOCK_REMOTE_VERSION_FILE", &version_file)
            .env("MOCK_UPGRADE_TARGET_VERSION", &target_version_line)
            .env(ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS, "25")
            .env(ENV_WELLS_TUNNEL_HEALTH_MS, "25")
            .env(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, "3000")
            .args(args)
            .output()
            .expect("run wells cli")
    };

    // 1. Check detects outdated legacy daemon (`upgrade_recommended`).
    let check_before = run_cli(&["machine", "check", "upgradable", "--json"]);
    assert!(!check_before.status.success());
    let before_json: Value =
        serde_json::from_slice(&check_before.stdout).expect("check before JSON");
    assert_eq!(before_json["status"], "upgrade_recommended");
    assert_eq!(before_json["remote_binary_version"], "0.0.9");

    // 2. Dry-run previews plan without modifying the remote daemon!
    let dry_run = run_cli(&[
        "machine",
        "upgrade",
        "upgradable",
        "--dry-run",
        "--upgrade-cmd",
        "upgrade-wells-mock",
        "--json",
    ]);
    assert!(
        dry_run.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let dry_json: Value = serde_json::from_slice(&dry_run.stdout).expect("dry-run JSON");
    assert_eq!(dry_json["outcome"], "dry_run");
    assert_eq!(dry_json["plan"]["dry_run"], true);
    assert_eq!(dry_json["plan"]["remote_command"], "upgrade-wells-mock");
    assert_eq!(
        fs::read_to_string(&version_file).unwrap().trim(),
        format!("{PROTOCOL_VERSION} 0.0.9 -")
    );

    // 2b. Failed remote upgrade reports structured `failed` and leaves remote version unchanged.
    let failed_upgrade = run_cli(&[
        "machine",
        "upgrade",
        "upgradable",
        "--upgrade-cmd",
        "upgrade-fail-mock",
        "--json",
    ]);
    assert!(!failed_upgrade.status.success());
    let fail_json: Value = serde_json::from_slice(&failed_upgrade.stdout).expect("fail JSON");
    assert_eq!(fail_json["outcome"], "failed");
    assert!(
        fail_json["command_stderr"]
            .as_str()
            .unwrap_or("")
            .contains("remote package mirror unreachable")
    );
    assert_eq!(
        fs::read_to_string(&version_file).unwrap().trim(),
        format!("{PROTOCOL_VERSION} 0.0.9 -")
    );

    // 2c. Unsafe upgrade command with subshell injection is rejected before touching SSH.
    let unsafe_upgrade = run_cli(&[
        "machine",
        "upgrade",
        "upgradable",
        "--upgrade-cmd",
        "echo $(whoami)",
    ]);
    assert!(!unsafe_upgrade.status.success());

    // 3. Execute upgrade -> updates remote version and re-verifies `compatible`!
    let upgrade_out = run_cli(&[
        "machine",
        "upgrade",
        "upgradable",
        "--upgrade-cmd",
        "upgrade-wells-mock",
        "--json",
    ]);
    assert!(
        upgrade_out.status.success(),
        "upgrade failed: stdout={} stderr={}",
        String::from_utf8_lossy(&upgrade_out.stdout),
        String::from_utf8_lossy(&upgrade_out.stderr)
    );
    let upg_json: Value = serde_json::from_slice(&upgrade_out.stdout).expect("upgrade JSON");
    assert_eq!(upg_json["outcome"], "upgraded");
    assert_eq!(upg_json["before"]["status"], "upgrade_recommended");
    assert_eq!(upg_json["after"]["status"], "compatible");
    assert_eq!(upg_json["after"]["remote_binary_version"], BINARY_VERSION);

    // 4. Subsequent check returns exit 0 (`compatible`).
    let check_after = run_cli(&["machine", "check", "upgradable", "--json"]);
    assert!(check_after.status.success());
    let after_json: Value = serde_json::from_slice(&check_after.stdout).expect("check after JSON");
    assert_eq!(after_json["status"], "compatible");

    // 5. Simulate major protocol mismatch (`9.0.0`) -> `incompatible_protocol`.
    fs::write(&version_file, "9.0.0 9.0.0 9.0.0\n").expect("write incompatible protocol");
    let check_incompat = run_cli(&["machine", "check", "upgradable", "--json"]);
    assert!(!check_incompat.status.success());
    let incompat_json: Value =
        serde_json::from_slice(&check_incompat.stdout).expect("incompat JSON");
    assert_eq!(incompat_json["status"], "incompatible_protocol");

    // Teardown tunnel supervisor and mock daemon cleanly.
    let rm_out = local_sb
        .command(wells_bin())
        .args(["machine", "remove", "upgradable"])
        .output()
        .expect("remove upgradable");
    assert!(rm_out.status.success());

    let _ = mock_shutdown.send(true);
    let _ = mock_task.await;
    local_sb.assert_no_leaks().expect("no local leaks");
    remote_sb.assert_no_leaks().expect("no remote leaks");
}

#[tokio::test]
async fn remove_machine_disconnects_locally_without_terminating_remote_sessions() {
    let mut local_sb = TestSandbox::new().expect("create local sandbox");
    let mut remote_sb = TestSandbox::new().expect("create remote sandbox");

    start_daemon_cli(&mut local_sb);
    start_daemon_cli(&mut remote_sb);

    // Spawn a live interactive agent session on the remote daemon.
    let remote_agent = remote_sb
        .mock_agents()
        .write_interactive_echo("remote_live_job.sh")
        .expect("write remote mock agent");
    let run_out = remote_sb
        .command(wells_bin())
        .args(["run", "--bg", "--name", "remote-job", "--json", "--"])
        .arg(&remote_agent)
        .output()
        .expect("spawn remote-job");
    assert!(
        run_out.status.success(),
        "spawn remote-job failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let wait_out = remote_sb
        .command(wells_bin())
        .args(["wait", "remote-job", "--state", "blocked", "--timeout", "5"])
        .output()
        .expect("wait remote-job blocked");
    assert!(wait_out.status.success());

    // Capture the remote session's live PID before connecting/removing.
    let remote_ls_before = remote_sb
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("remote ls before");
    assert!(remote_ls_before.status.success());
    let before_json: Value =
        serde_json::from_slice(&remote_ls_before.stdout).expect("remote ls before JSON");
    let remote_session_before = before_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "remote-job")
        .expect("remote-job present before");
    let job_pid = remote_session_before["process"]["pid"]
        .as_u64()
        .expect("remote-job running pid") as u32;
    assert!(
        is_process_alive(job_pid),
        "remote-job process must be alive"
    );

    // Register remote machine on local sandbox and connect via mock_ssh tunnel.
    let mock_ssh = write_mock_ssh(local_sb.root_dir());
    let add_out = local_sb
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@remote-work.example",
            "--name",
            "workbox",
            "--remote-socket",
            &remote_sb.socket_path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("add workbox");
    assert!(add_out.status.success());
    let add_json: Value = serde_json::from_slice(&add_out.stdout).expect("add JSON");
    let local_tunnel_sock = PathBuf::from(
        add_json["machine"]["local_socket"]
            .as_str()
            .expect("local_socket"),
    );

    let login_out = local_sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .env(ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS, "25")
        .env(ENV_WELLS_TUNNEL_HEALTH_MS, "25")
        .env(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, "3000")
        .args(["machine", "login", "workbox", "--json"])
        .output()
        .expect("login workbox");
    assert!(
        login_out.status.success(),
        "login workbox failed: stdout={} stderr={}",
        String::from_utf8_lossy(&login_out.stdout),
        String::from_utf8_lossy(&login_out.stderr)
    );
    let login_json: Value = serde_json::from_slice(&login_out.stdout).expect("login JSON");
    assert_eq!(login_json["status"], "connected");
    assert_eq!(login_json["tunnel_ready"], true);

    // Confirm local federated `wells ls` sees the live remote job over the tunnel.
    let fed_ls = local_sb
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &mock_ssh)
        .args(["ls", "--json"])
        .output()
        .expect("federated ls");
    assert!(fed_ls.status.success());
    let fed_json: Value = serde_json::from_slice(&fed_ls.stdout).expect("fed ls JSON");
    assert!(
        fed_json["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["machine"] == "workbox" && s["name"] == "remote-job"),
        "expected workbox:remote-job in federated ls: {fed_json}"
    );

    // Remove the machine locally using `wells machine remove workbox`.
    let remove_out = local_sb
        .command(wells_bin())
        .args(["machine", "remove", "workbox", "--json"])
        .output()
        .expect("wells machine remove workbox");
    assert!(
        remove_out.status.success(),
        "remove workbox failed: {}",
        String::from_utf8_lossy(&remove_out.stderr)
    );

    // Local registry must now be empty and local tunnel socket cleaned up.
    let local_mls = local_sb
        .command(wells_bin())
        .args(["machine", "ls", "--json"])
        .output()
        .expect("local machine ls after remove");
    assert!(local_mls.status.success());
    let local_mls_json: Value = serde_json::from_slice(&local_mls.stdout).expect("mls JSON");
    assert!(local_mls_json["machines"].as_array().unwrap().is_empty());
    assert!(
        !local_tunnel_sock.exists(),
        "local forwarded socket should be removed when tunnel stops"
    );

    // CRITICAL ASSERTION: Remote daemon and its live `remote-job` session MUST STILL BE RUNNING!
    assert!(
        is_process_alive(job_pid),
        "remote-job process must remain alive after local `wells machine remove`"
    );
    let remote_ls_after = remote_sb
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("remote ls after remove");
    assert!(remote_ls_after.status.success());
    let after_json: Value =
        serde_json::from_slice(&remote_ls_after.stdout).expect("remote ls after JSON");
    let remote_session_after = after_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "remote-job")
        .expect("remote-job must still exist on remote daemon");
    assert_eq!(
        remote_session_after["process"]["kind"], "running",
        "remote-job must remain in Running state: {remote_session_after}"
    );
    assert_eq!(remote_session_after["process"]["pid"], job_pid as u64);

    // Prove the remote session is still interactive and responsive!
    let send_still_alive = remote_sb
        .command(wells_bin())
        .args(["send", "remote-job", "still-running-after-remove"])
        .output()
        .expect("send remote-job after remove");
    assert!(send_still_alive.status.success());
    let wait_still_alive = remote_sb
        .command(wells_bin())
        .args(["wait", "remote-job", "--state", "blocked", "--timeout", "5"])
        .output()
        .expect("wait remote-job");
    assert!(wait_still_alive.status.success());
    let read_still_alive = remote_sb
        .command(wells_bin())
        .args(["read", "remote-job"])
        .output()
        .expect("read remote-job");
    assert!(read_still_alive.status.success());
    assert!(
        String::from_utf8_lossy(&read_still_alive.stdout)
            .contains("ECHO:still-running-after-remove")
    );

    stop_daemon_cli(&local_sb);
    stop_daemon_cli(&remote_sb);
    local_sb.assert_no_leaks().expect("no local leaks");
    remote_sb.assert_no_leaks().expect("no remote leaks");
}

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use wells_app::remote::{LinkStatus, RemoteLinkConfig, load_machine, next_status};
use wells_app::{AppBackend, AppBackendConfig, BackendCommand, BackendEvent, PaneId};
use wells_core::{
    DaemonClient, MachineRegistry, RuntimePaths, machines_registry_path, stop_machine_tunnel,
};
use wells_protocol::{ProcessState, SessionInfo, SessionListParams};
use wells_test_harness::{TestSandbox, wait_until};

const EVENT_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_PANE: PaneId = PaneId(1);
const LOCAL_PANE: PaneId = PaneId(2);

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

fn run_ok(sandbox: &TestSandbox, args: &[&str]) -> Vec<u8> {
    let out = sandbox
        .command(wells_bin())
        .args(args)
        .output()
        .expect("run wells");
    assert!(
        out.status.success(),
        "wells {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn start_daemon(sandbox: &mut TestSandbox) {
    let out = run_ok(sandbox, &["server", "start", "--json"]);
    let json: Value = serde_json::from_slice(&out).expect("server start JSON");
    sandbox.track_pgid(json["pid"].as_u64().expect("daemon pid") as u32);
}

/// Offline `ssh` stand-in doing real `-N -L` Unix socket forwarding. While a `network-down`
/// file sits next to the script every connection attempt fails, like a sleeping laptop.
fn write_stub_ssh(dir: &Path) -> PathBuf {
    let script_path = dir.join("stub_ssh.py");
    let script = r#"#!/usr/bin/env python3
import os, select, signal, socket, sys, threading

args = sys.argv[1:]
if os.path.exists(os.path.join(os.path.dirname(os.path.abspath(__file__)), "network-down")):
    sys.stderr.write("ssh: connect to host gpu.example port 22: Network is unreachable\n")
    sys.exit(255)
forward = None
i = 0
while i < len(args):
    if args[i] == "-L" and i + 1 < len(args):
        forward = args[i + 1]
        i += 2
    else:
        i += 1
if not forward or ":" not in forward:
    sys.exit(255)
local_sock, remote_sock = forward.split(":", 1)
if not os.path.exists(remote_sock):
    sys.exit(255)
server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
server.bind(local_sock)
server.listen(32)
stop_event = threading.Event()
open_socks = []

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
        return
    open_socks.extend([client_sock, upstream])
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
    for sock in open_socks:
        try:
            sock.shutdown(socket.SHUT_RDWR)
            sock.close()
        except OSError:
            pass
    server.close()
    try:
        os.unlink(local_sock)
    except OSError:
        pass
"#;
    fs::write(&script_path, script).expect("write stub ssh");
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).expect("chmod stub ssh");
    script_path
}

fn register_machine(local: &TestSandbox, alias: &str, remote_socket: &Path, ssh_bin: &Path) {
    run_ok(
        local,
        &[
            "machine",
            "add",
            "dev@gpu.example",
            "--name",
            alias,
            "--remote-socket",
            &remote_socket.display().to_string(),
        ],
    );
    let path = machines_registry_path(&sandbox_paths(local));
    let mut registry = MachineRegistry::load(&path).expect("load registry");
    let mut config = registry.remove(alias).expect("registered machine");
    config.ssh_bin = Some(ssh_bin.display().to_string());
    registry.add(config).expect("re-add machine");
    registry.save_atomic(&path).expect("save registry");
}

fn remote_backend(local: &TestSandbox, alias: &str) -> AppBackend {
    let local_paths = sandbox_paths(local);
    let machine = load_machine(&local_paths, alias).expect("machine config");
    AppBackend::start_with_config(AppBackendConfig::for_remote(RemoteLinkConfig::new(
        machine,
        local_paths,
        wells_bin(),
    )))
}

fn local_backend(local: &TestSandbox) -> AppBackend {
    AppBackend::start_with_config(AppBackendConfig {
        paths: sandbox_paths(local),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: Default::default(),
        remote: None,
    })
}

/// Collects events until `pick` matches, tracking the link status along the way.
fn expect_event<T>(
    backend: &AppBackend,
    status: &mut LinkStatus,
    seen: &mut Vec<BackendEvent>,
    what: &str,
    mut pick: impl FnMut(&BackendEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    while Instant::now() < deadline {
        let Some(event) = backend.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        *status = next_status(status, &event);
        let found = pick(&event);
        seen.push(event);
        if let Some(found) = found {
            return found;
        }
    }
    panic!("timed out waiting for {what}; status={status:?}; events={seen:#?}");
}

fn spawn_into(backend: &AppBackend, pane_id: PaneId, name: &str, script: &Path) {
    assert!(backend.send(BackendCommand::SpawnIntoPane {
        pane_id,
        name: Some(name.to_owned()),
        command: vec![script.display().to_string()],
        cwd: None,
        cols: 100,
        rows: 30,
    }));
}

fn spawned_session(event: &BackendEvent, pane: PaneId) -> Option<SessionInfo> {
    match event {
        BackendEvent::PaneSpawned { pane_id, session } if *pane_id == pane => {
            Some((**session).clone())
        }
        _ => None,
    }
}

fn snapshot_for(event: &BackendEvent, pane: PaneId) -> Option<String> {
    match event {
        BackendEvent::PaneSnapshot {
            pane_id,
            session_id,
            ..
        } if *pane_id == pane => Some(session_id.as_str().to_owned()),
        _ => None,
    }
}

fn read_session(sandbox: &TestSandbox, target: &str) -> String {
    String::from_utf8_lossy(&run_ok(sandbox, &["read", target, "--lines", "200"])).into_owned()
}

async fn wait_for_output(sandbox: &TestSandbox, target: &str, needle: &str) -> String {
    let label = format!("{target} prints {needle}");
    wait_until(EVENT_TIMEOUT, Duration::from_millis(50), &label, || {
        let text = read_session(sandbox, target);
        async move { text.contains(needle).then_some(text) }
    })
    .await
    .expect("session output")
}

async fn session_on(paths: &RuntimePaths, id: &str) -> SessionInfo {
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .expect("session.list")
        .sessions
        .into_iter()
        .find(|s| s.id.as_str() == id)
        .unwrap_or_else(|| panic!("session {id} missing on {}", paths.socket_path.display()))
}

fn running_pid(session: &SessionInfo) -> u32 {
    match session.process {
        ProcessState::Running { pid } => pid,
        ref other => panic!("session {} not running: {other:?}", session.id.as_str()),
    }
}

fn tunnel_processes(root: &Path) -> Vec<String> {
    let out = std::process::Command::new("ps")
        .args(["-axo", "pid,command"])
        .output()
        .expect("ps");
    let root = root.display().to_string();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&root) && !line.contains(" ps "))
        .map(str::to_owned)
        .collect()
}

async fn cleanup(local: &mut TestSandbox, remote: &mut TestSandbox, alias: &str) {
    stop_machine_tunnel(&sandbox_paths(local), alias, Duration::from_secs(3))
        .await
        .expect("stop tunnel");
    let root = local.root_dir().to_path_buf();
    let leftovers = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(50),
        "tunnel processes gone",
        || {
            let procs = tunnel_processes(&root);
            async move {
                procs
                    .iter()
                    .all(|p| !p.contains("stub_ssh") && !p.contains("machine connect"))
                    .then_some(())
            }
        },
    )
    .await;
    assert!(
        leftovers.is_ok(),
        "orphaned tunnel: {:?}",
        tunnel_processes(&root)
    );
    run_ok(local, &["server", "stop"]);
    run_ok(remote, &["server", "stop"]);
    local.assert_no_leaks().expect("no local leaks");
    remote.assert_no_leaks().expect("no remote leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_space_spawns_isolates_same_name_and_reattaches_without_replaying_input() {
    let mut local = TestSandbox::new().expect("local sandbox");
    let mut remote = TestSandbox::new().expect("remote sandbox");
    start_daemon(&mut local);
    start_daemon(&mut remote);
    let stub = write_stub_ssh(local.root_dir());
    let network_down = local.root_dir().join("network-down");
    register_machine(&local, "gpu", remote.socket_path(), &stub);
    let remote_agent = remote
        .mock_agents()
        .write_interactive_echo("remote-echo")
        .expect("remote agent");
    let local_agent = local
        .mock_agents()
        .write_interactive_echo("local-echo")
        .expect("local agent");

    let gpu = remote_backend(&local, "gpu");
    let mut status = LinkStatus::default();
    let mut seen = Vec::new();
    expect_event(&gpu, &mut status, &mut seen, "gpu connected", |e| {
        matches!(e, BackendEvent::Connected(true)).then_some(())
    });
    assert!(status.is_connected());

    spawn_into(&gpu, REMOTE_PANE, "worker", &remote_agent);
    let remote_session = expect_event(&gpu, &mut status, &mut seen, "remote spawn", |e| {
        spawned_session(e, REMOTE_PANE)
    });
    expect_event(&gpu, &mut status, &mut seen, "remote snapshot", |e| {
        snapshot_for(e, REMOTE_PANE)
    });
    let remote_id = remote_session.id.as_str().to_owned();
    let remote_pid = running_pid(&session_on(&sandbox_paths(&remote), &remote_id).await);

    let home = local_backend(&local);
    let mut local_status = LinkStatus::default();
    let mut local_seen = Vec::new();
    spawn_into(&home, LOCAL_PANE, "worker", &local_agent);
    let local_session = expect_event(
        &home,
        &mut local_status,
        &mut local_seen,
        "local spawn",
        |e| spawned_session(e, LOCAL_PANE),
    );
    assert_ne!(local_session.id, remote_session.id);
    assert_eq!(local_session.name.as_deref(), Some("worker"));
    assert_eq!(remote_session.name.as_deref(), Some("worker"));

    wait_for_output(&remote, "worker", "READY").await;
    gpu.send(BackendCommand::SendRawInput {
        pane_id: REMOTE_PANE,
        bytes: b"hello-remote\r".to_vec(),
    });
    wait_for_output(&remote, "worker", "ECHO:hello-remote").await;
    let local_text = wait_for_output(&local, "worker", "READY").await;
    assert!(!local_text.contains("hello-remote"), "{local_text}");

    fs::write(&network_down, "1").expect("simulate network loss");
    stop_machine_tunnel(&sandbox_paths(&local), "gpu", Duration::from_secs(3))
        .await
        .expect("kill tunnel");
    expect_event(&gpu, &mut status, &mut seen, "gpu disconnected", |e| {
        matches!(e, BackendEvent::Connected(false)).then_some(())
    });
    gpu.send(BackendCommand::SendRawInput {
        pane_id: REMOTE_PANE,
        bytes: b"typed-while-offline\r".to_vec(),
    });
    gpu.send(BackendCommand::SendText {
        target: remote_id.clone(),
        text: "sent-while-offline".to_owned(),
    });
    let dropped = expect_event(&gpu, &mut status, &mut seen, "input dropped", |e| match e {
        BackendEvent::InputDropped { pane_id, message } if *pane_id == Some(REMOTE_PANE) => {
            Some(message.clone())
        }
        _ => None,
    });
    assert!(dropped.contains("gpu is disconnected"), "{dropped}");
    expect_event(&gpu, &mut status, &mut seen, "link failure reported", |e| {
        matches!(e, BackendEvent::LinkFailed(_)).then_some(())
    });
    assert!(!status.is_connected());
    assert!(status.last_error().is_some(), "{status:?}");

    let during = session_on(&sandbox_paths(&remote), &remote_id).await;
    assert_eq!(running_pid(&during), remote_pid, "remote work kept running");

    fs::remove_file(&network_down).expect("restore network");
    expect_event(&gpu, &mut status, &mut seen, "gpu reconnected", |e| {
        matches!(e, BackendEvent::Connected(true)).then_some(())
    });
    let reattached = expect_event(&gpu, &mut status, &mut seen, "pane reattached", |e| {
        snapshot_for(e, REMOTE_PANE)
    });
    assert_eq!(reattached, remote_id);
    assert_eq!(
        running_pid(&session_on(&sandbox_paths(&remote), &remote_id).await),
        remote_pid
    );

    gpu.send(BackendCommand::SendRawInput {
        pane_id: REMOTE_PANE,
        bytes: b"after-reconnect\r".to_vec(),
    });
    let text = wait_for_output(&remote, "worker", "ECHO:after-reconnect").await;
    assert!(!text.contains("typed-while-offline"), "{text}");
    assert!(!text.contains("sent-while-offline"), "{text}");
    let local_text = read_session(&local, "worker");
    assert!(!local_text.contains("after-reconnect"), "{local_text}");

    gpu.send(BackendCommand::SpawnIntoPane {
        pane_id: PaneId(3),
        name: None,
        command: Vec::new(),
        cwd: Some("/nonexistent/wells-f44".to_owned()),
        cols: 80,
        rows: 24,
    });
    let failure = expect_event(&gpu, &mut status, &mut seen, "spawn failure", |e| match e {
        BackendEvent::PaneSpawnFailed { pane_id, message } if *pane_id == PaneId(3) => {
            Some(message.clone())
        }
        _ => None,
    });
    assert!(failure.contains("Spawn failed"), "{failure}");

    drop(gpu);
    drop(home);
    cleanup(&mut local, &mut remote, "gpu").await;
}

async fn serve_status_with_protocol(socket: PathBuf, protocol: &'static str) {
    let listener = UnixListener::bind(&socket).expect("bind fake daemon");
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            break;
        };
        let socket = socket.clone();
        tokio::spawn(async move {
            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(request) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": request.get("id").cloned().unwrap_or(Value::Null),
                    "result": {
                        "protocol_version": protocol,
                        "server_version": "9.9.9",
                        "binary_version": "9.9.9",
                        "pid": std::process::id(),
                        "uptime_ms": 1,
                        "session_count": 0,
                        "running_session_count": 0,
                        "socket_path": socket.display().to_string(),
                    }
                });
                let mut bytes = serde_json::to_vec(&reply).expect("encode");
                bytes.push(b'\n');
                if writer.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_daemon_with_other_protocol_is_refused_with_upgrade_hint() {
    let mut local = TestSandbox::new().expect("local sandbox");
    start_daemon(&mut local);
    let fake_socket = local.root_dir().join("old.sock");
    let server = tokio::spawn(serve_status_with_protocol(fake_socket.clone(), "99.0.0"));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "fake daemon",
        || {
            let ready = fake_socket.exists();
            async move { ready.then_some(()) }
        },
    )
    .await
    .expect("fake daemon socket");
    run_ok(
        &local,
        &[
            "machine",
            "add",
            "dev@old.example",
            "--name",
            "old",
            "--remote-socket",
            "/tmp/wells-old/daemon.sock",
            "--local-socket",
            &fake_socket.display().to_string(),
        ],
    );

    let old = remote_backend(&local, "old");
    let mut status = LinkStatus::default();
    let mut seen = Vec::new();
    let message = expect_event(
        &old,
        &mut status,
        &mut seen,
        "protocol refusal",
        |e| match e {
            BackendEvent::LinkFailed(message) => Some(message.clone()),
            _ => None,
        },
    );
    assert!(message.contains("Protocol mismatch with old"), "{message}");
    assert!(message.contains("wells machine upgrade old"), "{message}");
    old.send(BackendCommand::SpawnIntoPane {
        pane_id: PaneId(1),
        name: None,
        command: Vec::new(),
        cwd: None,
        cols: 80,
        rows: 24,
    });
    let failure = expect_event(&old, &mut status, &mut seen, "spawn refused", |e| match e {
        BackendEvent::PaneSpawnFailed { message, .. } => Some(message.clone()),
        _ => None,
    });
    assert!(failure.contains("old is disconnected"), "{failure}");
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, BackendEvent::Connected(true))),
        "a mismatched daemon must never count as connected"
    );

    drop(old);
    server.abort();
    run_ok(&local, &["server", "stop"]);
    local.assert_no_leaks().expect("no leaks");
}

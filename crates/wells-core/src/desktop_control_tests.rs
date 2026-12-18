use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use wells_protocol::desktop::{DesktopCall, desktop_error_code, desktop_method};
use wells_protocol::error_code;

use super::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/wdc-{}-{seq}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path).expect("clear temp dir");
        }
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn daemon_socket(&self) -> PathBuf {
        self.0.join("d.sock")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("failed to remove {}: {err}", self.0.display());
        }
    }
}

fn info() -> DesktopServerInfo {
    DesktopServerInfo {
        pid: 4242,
        app_version: "0.1.0+test".to_owned(),
    }
}

fn answer_with<F>(receiver: Receiver<DesktopRequest>, handler: F) -> thread::JoinHandle<()>
where
    F: Fn(&DesktopCall) -> DesktopReply + Send + 'static,
{
    thread::spawn(move || {
        while let Ok(request) = receiver.recv() {
            let reply = handler(&request.call);
            assert!(request.respond(reply), "requester must still be waiting");
        }
    })
}

fn window_value(id: u64) -> Value {
    json!({
        "id": id,
        "title": format!("wells {id}"),
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "scale_factor": 2.0,
        "focused": id == 2,
        "active_space": "Default",
        "active_tab": "Tab 1"
    })
}

#[test]
fn socket_path_sits_next_to_daemon_socket_and_round_trips_pid() {
    let path = desktop_socket_path(Path::new("/tmp/wells-501/daemon.sock"), 77);
    assert_eq!(path, PathBuf::from("/tmp/wells-501/desktop-77.sock"));
    let name = path.file_name().and_then(|n| n.to_str()).expect("name");
    assert_eq!(parse_desktop_socket_pid(name), Some(77));
    assert_eq!(
        desktop_socket_path(Path::new("daemon.sock"), 5),
        PathBuf::from("desktop-5.sock")
    );
}

#[test]
fn parse_pid_rejects_foreign_or_malformed_names() {
    for name in [
        "daemon.sock",
        "desktop-.sock",
        "desktop-0.sock",
        "desktop-12a.sock",
        "desktop-+1.sock",
        "desktop-12.sock.bak",
        "desktop-99999999999.sock",
    ] {
        assert_eq!(parse_desktop_socket_pid(name), None, "{name}");
    }
}

#[test]
fn scan_reports_liveness_and_missing_dir_is_empty() {
    let dir = TempDir::new();
    let socket = dir.daemon_socket();
    fs::write(dir.0.join("desktop-11.sock"), b"").expect("write");
    fs::write(dir.0.join("desktop-22.sock"), b"").expect("write");
    fs::write(dir.0.join("daemon.pid"), b"1").expect("write");
    let endpoints = scan_desktop_endpoints(&socket, |pid| pid == 22).expect("scan");
    let summary: Vec<(u32, bool)> = endpoints.iter().map(|e| (e.pid, e.alive)).collect();
    assert_eq!(summary, vec![(11, false), (22, true)]);

    let missing = dir.0.join("nope").join("d.sock");
    assert!(
        scan_desktop_endpoints(&missing, |_| true)
            .expect("scan")
            .is_empty()
    );
}

#[test]
fn stale_sweep_removes_only_dead_foreign_sockets() {
    let dir = TempDir::new();
    let socket = dir.daemon_socket();
    for pid in [11, 22, 33] {
        fs::write(dir.0.join(format!("desktop-{pid}.sock")), b"").expect("write");
    }
    let removed = remove_stale_desktop_sockets(&socket, 33, |pid| pid == 22).expect("sweep");
    assert_eq!(removed, vec![dir.0.join("desktop-11.sock")]);
    assert!(dir.0.join("desktop-22.sock").exists());
    assert!(dir.0.join("desktop-33.sock").exists());
}

#[test]
fn hub_resolves_requested_focused_or_first_window() {
    let hub = DesktopControlHub::default();
    let err = hub.resolve_window(None).expect_err("no window");
    assert_eq!(err.code, desktop_error_code::NO_WINDOW);

    let (first, _rx1) = hub.register(1);
    let (second, _rx2) = hub.register(2);
    assert_eq!(hub.resolve_window(None).expect("first"), 1);
    second.set_active(true);
    assert_eq!(hub.resolve_window(None).expect("focused"), 2);
    assert_eq!(hub.resolve_window(Some(1)).expect("explicit"), 1);
    let err = hub.resolve_window(Some(9)).expect_err("missing");
    assert_eq!(err.code, desktop_error_code::WINDOW_NOT_FOUND);
    assert!(err.message.contains("1, 2"), "{}", err.message);

    drop(second);
    assert_eq!(hub.window_ids(), vec![1]);
    drop(first);
    assert!(hub.window_ids().is_empty());
}

#[test]
fn hub_times_out_unresponsive_window_and_reports_closed_window() {
    let hub = DesktopControlHub::default();
    let (_registration, receiver) = hub.register(1);
    let err = hub
        .call_window(1, DesktopCall::State, Duration::from_millis(30))
        .expect_err("timeout");
    assert_eq!(err.code, desktop_error_code::WINDOW_UNRESPONSIVE);
    drop(receiver);
    let err = hub
        .call_window(1, DesktopCall::State, Duration::from_millis(30))
        .expect_err("closed");
    assert_eq!(err.code, desktop_error_code::NO_WINDOW);
}

#[test]
fn dispatch_pings_without_windows_and_fans_out_window_listing() {
    let hub = DesktopControlHub::default();
    let timeout = Duration::from_secs(2);
    let ping = hub
        .dispatch(&info(), None, DesktopCall::Ping, timeout)
        .expect("ping");
    assert_eq!(ping["window_count"], 0);
    assert_eq!(ping["pid"], 4242);
    let err = hub
        .dispatch(&info(), None, DesktopCall::Windows, timeout)
        .expect_err("no windows");
    assert_eq!(err.code, desktop_error_code::NO_WINDOW);

    let (_r1, rx1) = hub.register(1);
    let (_r2, rx2) = hub.register(2);
    let _t1 = answer_with(rx1, |_| Ok(window_value(1)));
    let _t2 = answer_with(rx2, |_| Ok(window_value(2)));
    let listed = hub
        .dispatch(&info(), None, DesktopCall::Windows, timeout)
        .expect("windows");
    let ids: Vec<u64> = listed["windows"]
        .as_array()
        .expect("array")
        .iter()
        .map(|w| w["id"].as_u64().expect("id"))
        .collect();
    assert_eq!(ids, vec![1, 2]);
    assert!(
        listed["windows"]
            .as_array()
            .expect("array")
            .iter()
            .all(|w| w["pid"] == 4242)
    );
}

#[test]
fn server_serves_ndjson_over_owner_only_socket_and_cleans_up() {
    let dir = TempDir::new();
    let path = desktop_socket_path(&dir.daemon_socket(), 4242);
    let hub = DesktopControlHub::default();
    let (_registration, receiver) = hub.register(5);
    let _worker = answer_with(receiver, |call| match call {
        DesktopCall::State => Ok(json!({"surface": "terminal"})),
        DesktopCall::RunAction(params) => Err(JsonRpcError::new(
            desktop_error_code::UNKNOWN_ACTION,
            format!("unknown action `{}`", params.action_id),
        )),
        other => Err(JsonRpcError::internal_error(format!(
            "unexpected {other:?}"
        ))),
    });
    let server = DesktopControlServer::start(path.clone(), hub, info(), Duration::from_secs(2))
        .expect("start");
    let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let mut client = DesktopClient::connect(&path, Duration::from_secs(2)).expect("connect");
    let state = client.call(desktop_method::STATE, None).expect("state");
    assert_eq!(state["surface"], "terminal");
    let err = client
        .call(
            desktop_method::RUN_ACTION,
            Some(json!({"action_id": "nope"})),
        )
        .expect_err("unknown action");
    match err {
        DesktopClientError::Remote(error) => {
            assert_eq!(error.code, desktop_error_code::UNKNOWN_ACTION);
        }
        other => panic!("expected remote error, got {other}"),
    }
    let err = client.call("desktop.bogus", None).expect_err("method");
    assert!(
        matches!(&err, DesktopClientError::Remote(e) if e.code == error_code::METHOD_NOT_FOUND),
        "{err}"
    );
    drop(client);
    drop(server);
    assert!(!path.exists(), "server must unlink its socket on drop");
}

#[test]
fn server_replaces_leftover_socket_but_refuses_regular_files() {
    let dir = TempDir::new();
    let path = desktop_socket_path(&dir.daemon_socket(), 4242);
    let leftover = UnixListener::bind(&path).expect("leftover");
    drop(leftover);
    let server = DesktopControlServer::start(
        path.clone(),
        DesktopControlHub::default(),
        info(),
        Duration::from_secs(1),
    )
    .expect("replace leftover socket");
    drop(server);

    fs::write(&path, b"not a socket").expect("write");
    let err = DesktopControlServer::start(
        path.clone(),
        DesktopControlHub::default(),
        info(),
        Duration::from_secs(1),
    )
    .err()
    .expect("regular file must not be clobbered");
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).expect("read"), b"not a socket");
}

#[test]
fn handle_line_maps_parse_errors_and_keeps_request_id() {
    let hub = DesktopControlHub::default();
    let response = handle_line("{not json", &hub, &info(), Duration::from_millis(10));
    assert_eq!(
        response.error.as_ref().map(|e| e.code),
        Some(error_code::PARSE_ERROR)
    );
    let response = handle_line(
        r#"{"jsonrpc":"2.0","id":9,"method":"desktop.state"}"#,
        &hub,
        &info(),
        Duration::from_millis(10),
    );
    assert_eq!(response.id, Some(9.into()));
    assert_eq!(
        response.error.map(|e| e.code),
        Some(desktop_error_code::NO_WINDOW)
    );
}

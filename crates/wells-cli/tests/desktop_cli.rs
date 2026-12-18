use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use image::{Rgba, RgbaImage};
use serde_json::{Value, json};
use wells_core::desktop_control::{
    DesktopControlHub, DesktopControlServer, DesktopReply, DesktopRequest, DesktopServerInfo,
    WindowRegistration, desktop_socket_path,
};
use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{DesktopCall, desktop_error_code};
use wells_test_harness::TestSandbox;

const WINDOW_ID: u64 = 1;
const NATIVE_WINDOW: u64 = 4711;

#[derive(Default)]
struct FakeWindow {
    panes: usize,
}

impl FakeWindow {
    fn selection(&self) -> Value {
        json!({
            "window": WINDOW_ID,
            "surface": "terminal",
            "space": {"id": "space-1", "name": "Default", "index": 0, "count": 1},
            "tab": {"id": 1, "title": "Tab 1", "index": 0, "count": 1, "pinned": false},
            "focused_pane": 1,
            "pane_count": self.panes,
            "zoomed": false,
            "sidebar_visible": true,
            "inspector_open": false,
            "overlays": [],
            "daemon_connected": false
        })
    }

    fn answer(&mut self, call: &DesktopCall) -> DesktopReply {
        match call {
            DesktopCall::Windows => Ok(json!({
                "id": WINDOW_ID,
                "title": "wells",
                "bounds": {"x": 0.0, "y": 0.0, "width": 100.0, "height": 50.0},
                "scale_factor": 2.0,
                "focused": true,
                "native_window_number": NATIVE_WINDOW,
                "active_space": "Default",
                "active_tab": "Tab 1"
            })),
            DesktopCall::State => Ok(self.selection()),
            DesktopCall::Actions => Ok(json!({"window": WINDOW_ID, "actions": [
                {"id": "pane.split_right", "title": "Split Right", "description": "", "context": "terminal",
                 "params": [], "shortcut": "cmd+d", "available": true},
                {"id": "terminal.clear", "title": "Clear Terminal", "description": "", "context": "terminal",
                 "params": [], "available": false,
                 "unavailable_reason": "the focused pane has no attached session"}
            ]})),
            DesktopCall::RunAction(params) => self.run(&params.action_id, &params.params),
            DesktopCall::Capture(params) => Ok(json!({
                "window": WINDOW_ID,
                "native_window_number": NATIVE_WINDOW,
                "bounds": {"x": 0.0, "y": 0.0, "width": 100.0, "height": 50.0},
                "scale_factor": 2.0,
                "redact_regions": if params.redact {
                    json!([{"kind": "content", "rect": {"x": 0.0, "y": 10.0, "width": 100.0, "height": 40.0}}])
                } else {
                    json!([])
                }
            })),
            DesktopCall::Diagnostics => Ok(json!({
                "window": WINDOW_ID, "pid": std::process::id(), "app_version": "test",
                "daemon_connected": false, "daemon_socket": "/tmp/x.sock",
                "current": [{"source": "daemon", "severity": "error", "message": "not connected to the wells daemon"}],
                "recent": [{"source": "status", "severity": "error", "message": "Spawn failed", "at_ms": 1}]
            })),
            DesktopCall::Ping => Err(JsonRpcError::invalid_request("ping")),
        }
    }

    fn run(
        &mut self,
        id: &str,
        params: &std::collections::BTreeMap<String, String>,
    ) -> DesktopReply {
        match (id, params.get("name")) {
            ("pane.split_right", _) => {
                self.panes += 1;
                Ok(
                    json!({"action_id": id, "window": WINDOW_ID, "status_banner": "Split pane",
                          "selection": self.selection()}),
                )
            }
            ("space.new", None) => Err(JsonRpcError::new(
                desktop_error_code::INVALID_ACTION_PARAMS,
                "space.new: missing required parameter `name`",
            )),
            _ => Err(JsonRpcError::new(
                desktop_error_code::UNKNOWN_ACTION,
                format!("unknown action `{id}`"),
            )),
        }
    }
}

struct FakeApp {
    _server: DesktopControlServer,
    _registration: Option<WindowRegistration>,
}

fn serve(receiver: Receiver<DesktopRequest>) {
    let window = Arc::new(Mutex::new(FakeWindow { panes: 1 }));
    thread::spawn(move || {
        while let Ok(request) = receiver.recv() {
            let reply = window.lock().expect("fake window").answer(&request.call);
            assert!(request.respond(reply), "CLI must wait for the reply");
        }
    });
}

fn start_app(sandbox: &TestSandbox, with_window: bool) -> FakeApp {
    let hub = DesktopControlHub::default();
    let registration = with_window.then(|| {
        let (registration, receiver) = hub.register(WINDOW_ID);
        serve(receiver);
        registration
    });
    let info = DesktopServerInfo {
        pid: std::process::id(),
        app_version: "test".to_owned(),
    };
    let path = desktop_socket_path(sandbox.socket_path(), std::process::id());
    let server =
        DesktopControlServer::start(path, hub, info, Duration::from_secs(5)).expect("start server");
    FakeApp {
        _server: server,
        _registration: registration,
    }
}

fn wells(sandbox: &TestSandbox, args: &[&str]) -> Output {
    let mut full = vec!["desktop"];
    full.extend_from_slice(args);
    sandbox
        .run_wells(env!("CARGO_BIN_EXE_wells"), &full)
        .expect("run wells")
}

fn wells_with_env(sandbox: &TestSandbox, args: &[&str], key: &str, value: &Path) -> Output {
    let mut cmd = sandbox.command(env!("CARGO_BIN_EXE_wells"));
    cmd.arg("desktop").args(args).env(key, value);
    cmd.output().expect("run wells")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn dead_pid() -> u32 {
    let mut child = Command::new("/usr/bin/true").spawn().expect("spawn true");
    let pid = child.id();
    child.wait().expect("wait true");
    pid
}

fn fake_screencapture(sandbox: &TestSandbox, fixture: &Path, succeed: bool) -> PathBuf {
    let script = sandbox.bin_dir().join(if succeed {
        "capture-ok"
    } else {
        "capture-denied"
    });
    let body = if succeed {
        format!(
            "#!/bin/sh\nfor last; do :; done\necho \"$@\" > \"{}\"\ncp \"{}\" \"$last\"\n",
            sandbox.root_dir().join("capture-args").display(),
            fixture.display()
        )
    } else {
        "#!/bin/sh\necho 'could not create image from window' >&2\nexit 1\n".to_owned()
    };
    fs::write(&script, body).expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

#[test]
fn desktop_cli_reports_not_running_and_ignores_stale_sockets() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let stale = desktop_socket_path(sandbox.socket_path(), dead_pid());
    fs::write(&stale, b"").expect("stale socket file");

    let output = wells(&sandbox, &["state"]);
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("Wells.app is not running"),
        "{}",
        stderr(&output)
    );
    assert!(stderr(&output).contains("1 stale"), "{}", stderr(&output));

    let output = wells(&sandbox, &["windows", "--json"]);
    assert_eq!(output.status.code(), Some(3));
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json error");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("message")
            .contains("not running")
    );

    let output = wells(&sandbox, &["diagnose"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(stdout(&output).contains("stale"), "{}", stdout(&output));
    assert!(
        stale.exists(),
        "the CLI must not delete sockets it does not own"
    );
}

#[test]
fn desktop_cli_reports_running_app_without_windows() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let _app = start_app(&sandbox, false);
    for args in [
        vec!["windows"],
        vec!["state"],
        vec!["screenshot", "/tmp/never-written.png"],
    ] {
        let output = wells(&sandbox, &args);
        assert_eq!(
            output.status.code(),
            Some(4),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains("no window is open"),
            "{}",
            stderr(&output)
        );
    }
    assert!(!Path::new("/tmp/never-written.png").exists());
}

#[test]
fn desktop_cli_lists_windows_state_and_actions() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let _app = start_app(&sandbox, true);
    let pid = std::process::id();

    let output = wells(&sandbox, &["windows"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!("{pid}:{WINDOW_ID}")),
        "{}",
        stdout(&output)
    );

    let output = wells(&sandbox, &["windows", "--json"]);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["windows"][0]["pid"], pid);
    assert_eq!(payload["windows"][0]["native_window_number"], NATIVE_WINDOW);

    let output = wells(
        &sandbox,
        &["state", "--json", "--window", &format!("{pid}:1")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["surface"], "terminal");

    let output = wells(&sandbox, &["state"]);
    assert!(
        stdout(&output).contains("tab        Tab 1 (1/1)"),
        "{}",
        stdout(&output)
    );

    let output = wells(&sandbox, &["actions"]);
    assert!(
        stdout(&output).contains("terminal.clear"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("no attached session"));
    let output = wells(&sandbox, &["actions", "--available"]);
    assert!(stdout(&output).contains("pane.split_right"));
    assert!(
        !stdout(&output).contains("terminal.clear"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn desktop_cli_runs_actions_and_maps_errors() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let _app = start_app(&sandbox, true);

    let output = wells(&sandbox, &["run", "pane.split_right"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("ran pane.split_right"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("2 pane(s)"), "{}", stdout(&output));

    let output = wells(&sandbox, &["run", "pane.explode", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["error"]["code"], desktop_error_code::UNKNOWN_ACTION);

    let output = wells(&sandbox, &["run", "space.new"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("missing required parameter"),
        "{}",
        stderr(&output)
    );

    let output = wells(&sandbox, &["run", "space.new", "--param", "name"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("KEY=VALUE"), "{}", stderr(&output));

    let output = wells(&sandbox, &["state", "--window", "99"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("window 99 is not open"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn desktop_cli_screenshot_captures_and_redacts() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let _app = start_app(&sandbox, true);
    let fixture = sandbox.root_dir().join("fixture.png");
    RgbaImage::from_pixel(200, 100, Rgba([255, 255, 255, 255]))
        .save(&fixture)
        .expect("fixture");
    let capture = fake_screencapture(&sandbox, &fixture, true);

    let plain = sandbox.root_dir().join("plain.png");
    let output = wells_with_env(
        &sandbox,
        &["screenshot", plain.to_str().expect("utf8")],
        "WELLS_SCREENCAPTURE",
        &capture,
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let args = fs::read_to_string(sandbox.root_dir().join("capture-args")).expect("args");
    assert!(args.contains(&format!("-l{NATIVE_WINDOW}")), "{args}");
    let img = image::open(&plain).expect("plain").to_rgba8();
    assert_eq!(*img.get_pixel(10, 30), Rgba([255, 255, 255, 255]));

    let redacted = sandbox.root_dir().join("redacted.png");
    let output = wells_with_env(
        &sandbox,
        &[
            "screenshot",
            redacted.to_str().expect("utf8"),
            "--redact",
            "--json",
        ],
        "WELLS_SCREENCAPTURE",
        &capture,
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["redacted_regions"], 1);
    let img = image::open(&redacted).expect("redacted").to_rgba8();
    assert_eq!(*img.get_pixel(10, 5), Rgba([255, 255, 255, 255]));
    assert_eq!(*img.get_pixel(10, 30), Rgba([0, 0, 0, 255]));
    assert_eq!(*img.get_pixel(199, 99), Rgba([0, 0, 0, 255]));

    let denied = fake_screencapture(&sandbox, &fixture, false);
    let failed = sandbox.root_dir().join("failed.png");
    let output = wells_with_env(
        &sandbox,
        &["screenshot", failed.to_str().expect("utf8"), "--redact"],
        "WELLS_SCREENCAPTURE",
        &denied,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("Screen Recording"),
        "{}",
        stderr(&output)
    );
    assert!(!failed.exists());

    let output = wells(&sandbox, &["screenshot", "/tmp/shot.jpg"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains(".png"), "{}", stderr(&output));
}

#[test]
fn desktop_cli_diagnose_combines_local_and_app_reports() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let _app = start_app(&sandbox, true);
    let output = wells(&sandbox, &["diagnose"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("live"), "{text}");
    assert!(text.contains("not connected to the wells daemon"), "{text}");
    assert!(text.contains("Spawn failed"), "{text}");

    let output = wells(&sandbox, &["diagnose", "--json"]);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["local"]["desktop_endpoints"][0]["alive"], true);
    assert_eq!(payload["app"]["recent"][0]["severity"], "error");
}

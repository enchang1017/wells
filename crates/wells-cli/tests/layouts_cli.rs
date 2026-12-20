use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use wells_app::desktop_actions::{ActionEnvironment, describe_actions, prepare_action};
use wells_app::keymap::EffectiveKeymap;
use wells_app::layout_profiles::{LayoutProfiles, run_layout_action};
use wells_core::desktop_control::{
    DesktopControlHub, DesktopControlServer, DesktopReply, DesktopRequest, DesktopServerInfo,
    WindowRegistration, desktop_socket_path,
};
use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{
    DesktopActionsResult, DesktopCall, DesktopDiagnostic, DesktopDiagnosticsResult,
    DesktopRunActionParams, DesktopRunActionResult, DesktopSelection, DesktopSpaceRef,
    DesktopTabRef, desktop_error_code,
};
use wells_test_harness::TestSandbox;

const WINDOW_ID: u64 = 1;

struct LayoutWindow {
    profiles: LayoutProfiles,
    sidebar_visible: bool,
    inspector_open: bool,
}

impl LayoutWindow {
    fn selection(&self) -> DesktopSelection {
        DesktopSelection {
            window: WINDOW_ID,
            surface: "terminal".to_owned(),
            surface_team: None,
            space: DesktopSpaceRef {
                id: "space-1".to_owned(),
                name: "Default".to_owned(),
                index: 0,
                count: 1,
                machine: None,
            },
            tab: DesktopTabRef {
                id: 1,
                title: "Tab 1".to_owned(),
                index: 0,
                count: 1,
                pinned: false,
            },
            focused_pane: 1,
            pane_count: 1,
            zoomed: false,
            session: None,
            sidebar_visible: self.sidebar_visible,
            inspector_open: self.inspector_open,
            layout: Some(self.profiles.active_name().to_owned()),
            inbox_unread: None,
            devtools: None,
            git_branch: None,
            review: None,
            issue: None,
            overlays: Vec::new(),
            daemon_connected: false,
            machines: Vec::new(),
        }
    }

    fn apply_visibility(&mut self) {
        let docks = &self.profiles.active().docks;
        self.sidebar_visible = docks.left.visible;
        self.inspector_open = docks.right.visible;
    }

    fn answer(&mut self, call: &DesktopCall) -> DesktopReply {
        if self.profiles.reload().apply_visibility {
            self.apply_visibility();
        }
        let value = match call {
            DesktopCall::State => serde_json::to_value(self.selection()),
            DesktopCall::Actions => serde_json::to_value(DesktopActionsResult {
                window: WINDOW_ID,
                actions: describe_actions(&EffectiveKeymap::defaults(), &environment()),
            }),
            DesktopCall::RunAction(params) => return self.run(params),
            DesktopCall::Diagnostics => serde_json::to_value(self.diagnostics()),
            _ => return Err(JsonRpcError::invalid_request("not supported by this test")),
        };
        value.map_err(|err| JsonRpcError::internal_error(err.to_string()))
    }

    fn run(&mut self, params: &DesktopRunActionParams) -> DesktopReply {
        let prepared = prepare_action(&params.action_id, &params.params, &environment())?;
        let change = run_layout_action(&mut self.profiles, prepared.spec.action, &prepared.params)
            .ok_or_else(|| JsonRpcError::invalid_request("only layout actions are served"))?
            .map_err(|err| {
                JsonRpcError::new(
                    desktop_error_code::ACTION_FAILED,
                    format!("{}: {err}", params.action_id),
                )
            })?;
        if change.apply_visibility {
            self.apply_visibility();
        }
        serde_json::to_value(DesktopRunActionResult {
            action_id: params.action_id.clone(),
            window: WINDOW_ID,
            status_banner: Some(change.message),
            selection: self.selection(),
        })
        .map_err(|err| JsonRpcError::internal_error(err.to_string()))
    }

    fn diagnostics(&self) -> DesktopDiagnosticsResult {
        DesktopDiagnosticsResult {
            window: WINDOW_ID,
            pid: std::process::id(),
            app_version: "test".to_owned(),
            daemon_connected: false,
            daemon_socket: "/tmp/none.sock".to_owned(),
            current: self
                .profiles
                .warnings()
                .into_iter()
                .map(|message| DesktopDiagnostic {
                    source: "layouts".to_owned(),
                    severity: "warning".to_owned(),
                    message,
                    at_ms: None,
                })
                .collect(),
            recent: Vec::new(),
        }
    }
}

fn environment() -> ActionEnvironment {
    ActionEnvironment {
        blocking_overlay: None,
        tab_count: 1,
        focused_session_live: false,
    }
}

struct LayoutApp {
    _server: DesktopControlServer,
    _registration: WindowRegistration,
    dir: PathBuf,
}

fn serve(receiver: Receiver<DesktopRequest>, dir: PathBuf) {
    thread::spawn(move || {
        let profiles = LayoutProfiles::load(Some(dir), None);
        let mut window = LayoutWindow {
            profiles,
            sidebar_visible: true,
            inspector_open: false,
        };
        while let Ok(request) = receiver.recv() {
            let reply = window.answer(&request.call);
            assert!(request.respond(reply), "CLI must wait for the reply");
        }
    });
}

fn start_app(sandbox: &TestSandbox) -> LayoutApp {
    let dir = sandbox.root_dir().join("layouts");
    let hub = DesktopControlHub::default();
    let (registration, receiver) = hub.register(WINDOW_ID);
    serve(receiver, dir.clone());
    let info = DesktopServerInfo {
        pid: std::process::id(),
        app_version: "test".to_owned(),
    };
    let path = desktop_socket_path(sandbox.socket_path(), std::process::id());
    let server =
        DesktopControlServer::start(path, hub, info, Duration::from_secs(5)).expect("start server");
    LayoutApp {
        _server: server,
        _registration: registration,
        dir,
    }
}

fn wells(sandbox: &TestSandbox, args: &[&str]) -> Output {
    let mut full = vec!["desktop"];
    full.extend_from_slice(args);
    sandbox
        .run_wells(env!("CARGO_BIN_EXE_wells"), &full)
        .expect("run wells")
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid json ({err}): {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn state(sandbox: &TestSandbox) -> Value {
    let output = wells(sandbox, &["state", "--json"]);
    assert!(output.status.success(), "{output:?}");
    json(&output)
}

fn write(dir: &Path, file: &str, body: &str) {
    fs::create_dir_all(dir).expect("mkdir");
    fs::write(dir.join(file), body).expect("write");
}

#[test]
fn layout_actions_switch_duplicate_resize_and_reset_through_the_cli() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let app = start_app(&sandbox);

    let output = wells(
        &sandbox,
        &["run", "layout.switch", "-p", "name=Focus", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let result = json(&output);
    assert_eq!(result["selection"]["layout"], "Focus");
    assert_eq!(result["selection"]["sidebar_visible"], false);

    let output = wells(&sandbox, &["state"]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("layout     Focus"));

    let output = wells(
        &sandbox,
        &["run", "layout.resize", "-p", "dock=left", "-p", "size=300"],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Focus Copy"));
    let saved = fs::read_to_string(app.dir.join("focus-copy.json")).expect("user copy");
    assert!(saved.contains("\"size\": 300.0") && saved.contains("\"based_on\": \"Focus\""));

    let output = wells(&sandbox, &["run", "layout.reset", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let saved = fs::read_to_string(app.dir.join("focus-copy.json")).expect("user copy");
    assert!(saved.contains("\"size\": 252.0"), "{saved}");

    let output = wells(
        &sandbox,
        &["run", "layout.switch", "-p", "name=Nope", "--json"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        json(&output)["error"]["code"],
        desktop_error_code::ACTION_FAILED
    );
    let output = wells(
        &sandbox,
        &["run", "layout.resize", "-p", "dock=top", "-p", "size=1"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("left, right or bottom"));

    let output = wells(&sandbox, &["actions", "--json"]);
    let ids: Vec<String> = json(&output)["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|a| a["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    for id in [
        "layout.switch",
        "layout.duplicate",
        "layout.reset",
        "layout.toggle_panel",
    ] {
        assert!(ids.iter().any(|i| i == id), "{id} missing from {ids:?}");
    }
}

#[test]
fn hot_reload_keeps_the_previous_layout_when_a_file_turns_invalid() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let app = start_app(&sandbox);
    let valid = |visible: bool| {
        format!(
            r#"{{"name":"Mine","based_on":"Default","docks":{{"right":{{"visible":{visible}}}}}}}"#
        )
    };
    write(&app.dir, "mine.json", &valid(true));
    let output = wells(
        &sandbox,
        &["run", "layout.switch", "-p", "name=Mine", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(json(&output)["selection"]["inspector_open"], true);

    write(&app.dir, "mine.json", "{\"name\": ");
    let current = state(&sandbox);
    assert_eq!(current["layout"], "Mine");
    assert_eq!(current["inspector_open"], true);
    let output = wells(&sandbox, &["diagnose", "--json"]);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        text.contains("mine.json") && text.contains("keeping the last good version"),
        "{text}"
    );
    let output = wells(
        &sandbox,
        &["run", "layout.toggle_panel", "-p", "panel=teams"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("fix the file"));
    assert_eq!(
        fs::read_to_string(app.dir.join("mine.json")).expect("read"),
        "{\"name\": "
    );

    write(&app.dir, "mine.json", &valid(false));
    let current = state(&sandbox);
    assert_eq!(current["layout"], "Mine");
    assert_eq!(current["inspector_open"], false);
    let output = wells(&sandbox, &["diagnose", "--json"]);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("mine.json"));
}

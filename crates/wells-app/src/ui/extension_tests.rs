use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size,
};
use serde_json::json;
use wells_core::extensions::{
    ApprovalStore, ExtensionPaths, ExtensionStatus, HostConfig, SupervisorConfig, load_extension,
    new_record,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams, desktop_error_code};
use wells_test_harness::TestSandbox;

use super::{HIT_TARGETS, WellsAppView};

const PANEL: &str = "ext-panel-ext:demo.status";
const SCRIPT: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"panel","panel":"status","title":"Demo","items":[{"id":"boot","label":"booted","status":"ok"}]}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"ping"'*) printf '%s\n' '{"type":"heartbeat"}' ;;
    *'"action":"refresh"'*) printf '%s\n' '{"type":"panel","panel":"status","items":[{"id":"clicked","label":"refreshed","status":"busy"}]}' ;;
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#;

struct Fixture {
    sandbox: TestSandbox,
    paths: ExtensionPaths,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let exts = sandbox.root_dir().join("exts");
        let paths = ExtensionPaths::new(Some(exts), sandbox.state_dir());
        Self { sandbox, paths }
    }

    fn write(&self, name: &str) -> PathBuf {
        let dir = self.paths.source_dir(name).expect("dir");
        fs::create_dir_all(&dir).expect("mkdir");
        let manifest = json!({
            "manifest_version": 2,
            "name": name,
            "version": "1.0.0",
            "entry": {"path": "main.sh"},
            "panels": [{"id": "status", "title": "Status", "docks": ["bottom", "right"]}],
            "actions": [{"id": "refresh", "title": "Refresh"}],
        });
        fs::write(dir.join("manifest.json"), manifest.to_string()).expect("manifest");
        fs::write(dir.join("main.sh"), SCRIPT).expect("script");
        fs::set_permissions(dir.join("main.sh"), fs::Permissions::from_mode(0o755)).expect("x");
        dir
    }

    fn approve(&self, name: &str) {
        let dir = self.paths.source_dir(name).expect("dir");
        let loaded = load_extension(&dir, name).expect("load");
        let record = new_record(&loaded.manifest, &loaded.digest.hash, &BTreeSet::new());
        ApprovalStore::new(self.paths.approvals_file())
            .approve(name, record)
            .expect("approve");
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let runtime = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let layout_path = Some(self.sandbox.root_dir().join("layout.json"));
        let layouts = self.sandbox.root_dir().join("layouts");
        let mut config = HostConfig::new(self.paths.clone());
        config.supervisor = SupervisorConfig {
            ping_interval: Duration::from_millis(300),
            ..SupervisorConfig::default()
        };
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(runtime, layout_path, window, cx);
            view.enable_layout_profiles(Some(layouts), cx);
            view.enable_extensions(config, cx);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
        draw(vcx);
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn wait_until(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    what: &str,
    check: impl Fn(&WellsAppView) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        view.update(cx, |v, cx| v.refresh_extensions_now(cx));
        draw(cx);
        if view.read_with(cx, |v, _| check(v)) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn labels(view: &WellsAppView, name: &str) -> Vec<String> {
    view.extensions
        .views
        .iter()
        .find(|v| v.name == name)
        .and_then(|v| v.runtime.as_ref())
        .and_then(|r| r.panels.get("status"))
        .map(|c| c.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

fn status(view: &WellsAppView, name: &str) -> Option<ExtensionStatus> {
    view.extensions
        .views
        .iter()
        .find(|v| v.name == name)
        .map(|v| v.status)
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    action_id: &str,
    params: &[(&str, &str)],
) -> Result<serde_json::Value, wells_protocol::JsonRpcError> {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: action_id.to_owned(),
        params,
    });
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    draw(cx);
    reply
}

#[gpui::test]
fn approved_extension_panel_renders_in_a_dock_and_buttons_invoke_actions(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.write("demo");
    fixture.approve("demo");
    let (view, cx) = fixture.open(cx);
    wait_until(&view, cx, "boot panel", |v| labels(v, "demo") == ["booted"]);
    assert!(bounds(PANEL).is_none(), "panel is not in any dock yet");

    run(
        &view,
        cx,
        "layout.toggle_panel",
        &[("panel", "ext:demo.status"), ("dock", "bottom")],
    )
    .expect("place panel");
    assert!(
        bounds(PANEL).is_some(),
        "extension panel renders in the bottom dock"
    );
    assert!(bounds("ext-item-ext:demo.status-boot").is_some());

    let button = bounds("ext-action-ext:demo.status-refresh").expect("action button");
    cx.simulate_click(button.center(), Modifiers::none());
    wait_until(&view, cx, "action reply", |v| {
        labels(v, "demo") == ["refreshed"]
    });
    assert!(bounds("ext-item-ext:demo.status-clicked").is_some());

    run(
        &view,
        cx,
        "extension.invoke",
        &[("extension", "demo"), ("action", "refresh")],
    )
    .expect("invoke through desktop control");
    let err = run(
        &view,
        cx,
        "extension.invoke",
        &[("extension", "demo"), ("action", "nope")],
    )
    .expect_err("unknown action");
    assert_eq!(err.code, desktop_error_code::ACTION_FAILED);
    assert!(err.message.contains("no action `nope`"), "{}", err.message);
    view.update(cx, |v, _| v.shutdown_extensions());
}

fn click_in_settings(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, selector: &str) {
    view.update(cx, |v, _| v.open_settings());
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(target.center(), Modifiers::none());
}

fn wait_dead(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while wells_core::is_process_alive(pid) {
        assert!(Instant::now() < deadline, "revoked extension still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
fn settings_approve_and_revoke_control_whether_the_panel_runs(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.write("demo");
    let (view, cx) = fixture.open(cx);
    wait_until(&view, cx, "discovery", |v| {
        status(v, "demo") == Some(ExtensionStatus::Unapproved)
    });
    run(
        &view,
        cx,
        "layout.toggle_panel",
        &[("panel", "ext:demo.status"), ("dock", "bottom")],
    )
    .expect("place panel");
    assert!(
        bounds(PANEL).is_none(),
        "unapproved extensions render nothing"
    );
    assert!(
        !fixture.paths.snapshot_dir("demo").exists(),
        "unapproved code was never staged"
    );

    click_in_settings(&view, cx, "settings-ext-approve-demo");
    wait_until(&view, cx, "approved run", |v| {
        labels(v, "demo") == ["booted"]
    });
    let pid = view.read_with(cx, |v, _| {
        v.extensions.views[0]
            .runtime
            .as_ref()
            .and_then(|r| r.pid)
            .expect("pid")
    });

    click_in_settings(&view, cx, "settings-ext-revoke-demo");
    wait_until(&view, cx, "revocation", |v| {
        status(v, "demo") == Some(ExtensionStatus::Unapproved)
    });
    assert!(bounds(PANEL).is_none(), "revoked panel is removed");
    wait_dead(pid);
    let diagnostics = view.read_with(cx, |v, _| v.extension_warning());
    assert!(diagnostics.is_none());
}

#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wells_core::extensions::{
    ExtensionHost, ExtensionPaths, ExtensionStatus, ExtensionView, HostConfig, SupervisorConfig,
};
use wells_test_harness::TestSandbox;

pub const WAIT: Duration = Duration::from_secs(10);

pub const RESPONDER: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"type":"ping"'*) printf '%s\n' '{"type":"heartbeat"}' ;;
    *'"action":"refresh"'*) printf '%s\n' '{"type":"panel","panel":"status","items":[{"id":"last","label":"last action: refresh","status":"busy"}]}' ;;
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#;

pub struct ExtFixture {
    pub sandbox: TestSandbox,
    pub exts: PathBuf,
    pub paths: ExtensionPaths,
}

impl ExtFixture {
    pub fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let exts = sandbox.root_dir().join("exts");
        fs::create_dir_all(&exts).expect("exts");
        let paths = ExtensionPaths::new(Some(exts.clone()), sandbox.state_dir());
        Self {
            sandbox,
            exts,
            paths,
        }
    }

    pub fn write(&self, name: &str, manifest: &Value, script: &str) -> PathBuf {
        let dir = self.exts.join(name);
        fs::create_dir_all(&dir).expect("ext dir");
        fs::write(dir.join("manifest.json"), manifest.to_string()).expect("manifest");
        let entry = dir.join("main.sh");
        fs::write(&entry, format!("#!/bin/sh\n{script}")).expect("script");
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).expect("chmod");
        dir
    }

    pub fn marker(&self, name: &str, file: &str) -> PathBuf {
        self.paths.data_dir(name).join(file)
    }

    pub fn host(&self) -> ExtensionHost {
        self.host_with(fast_config())
    }

    pub fn host_with(&self, supervisor: SupervisorConfig) -> ExtensionHost {
        let mut config = HostConfig::new(self.paths.clone());
        config.supervisor = supervisor;
        config.home = Some(self.sandbox.root_dir().to_path_buf());
        ExtensionHost::new(config)
    }

    pub fn wells(&self, args: &[&str]) -> Output {
        let mut command = self.sandbox.command(env!("CARGO_BIN_EXE_wells"));
        command
            .args(args)
            .env("WELLS_EXTENSIONS_DIR", &self.exts)
            .env("HOME", self.sandbox.root_dir())
            .stdin(std::process::Stdio::null());
        command.output().expect("run wells")
    }

    pub fn wells_json(&self, args: &[&str]) -> Value {
        let output = self.wells(args);
        assert!(
            output.status.success(),
            "wells {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("json output")
    }

    pub fn approve(&self, name: &str) {
        let output = self.wells(&["ext", "approve", name, "--yes"]);
        assert!(
            output.status.success(),
            "approve failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

pub fn fast_config() -> SupervisorConfig {
    SupervisorConfig {
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(3),
        max_restarts: 2,
        backoff_base: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        shutdown_grace: Duration::from_millis(300),
        ..SupervisorConfig::default()
    }
}

pub fn manifest(name: &str, permissions: Value) -> Value {
    json!({
        "manifest_version": 2,
        "name": name,
        "version": "1.0.0",
        "entry": {"path": "main.sh"},
        "panels": [{"id": "status", "title": "Status", "docks": ["right", "bottom"]}],
        "actions": [{"id": "refresh", "title": "Refresh"}],
        "permissions": permissions,
    })
}

pub fn view(host: &ExtensionHost, name: &str) -> ExtensionView {
    host.views()
        .into_iter()
        .find(|view| view.name == name)
        .unwrap_or_else(|| panic!("extension {name} missing"))
}

pub fn wait_for(
    host: &mut ExtensionHost,
    name: &str,
    what: &str,
    predicate: impl Fn(&ExtensionView) -> bool,
) -> ExtensionView {
    let deadline = Instant::now() + WAIT;
    loop {
        host.reconcile();
        let current = view(host, name);
        if predicate(&current) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {current:#?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

pub fn item_labels(view: &ExtensionView, panel: &str) -> Vec<String> {
    view.runtime
        .as_ref()
        .and_then(|runtime| runtime.panels.get(panel))
        .map(|content| {
            content
                .items
                .iter()
                .map(|item| item.label.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub fn has_label(view: &ExtensionView, panel: &str, label: &str) -> bool {
    item_labels(view, panel).iter().any(|l| l == label)
}

pub fn is_running(view: &ExtensionView) -> bool {
    view.status == ExtensionStatus::Running
}

pub fn pid_alive(pid: u32) -> bool {
    wells_core::is_process_alive(pid)
}

pub fn wait_dead(pid: u32) {
    let deadline = Instant::now() + WAIT;
    while pid_alive(pid) {
        assert!(Instant::now() < deadline, "pid {pid} is still alive");
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn panel_line(items: &str) -> String {
    format!("printf '%s\\n' '{{\"type\":\"panel\",\"panel\":\"status\",\"items\":[{items}]}}'\n")
}

pub fn file_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

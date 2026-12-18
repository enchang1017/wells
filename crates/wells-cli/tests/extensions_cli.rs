#[path = "support/extensions.rs"]
mod support;

use std::fs;
use std::thread;
use std::time::Duration;

use serde_json::json;
use support::*;
use wells_core::extensions::ExtensionStatus;

fn boot_script(label: &str) -> String {
    format!(
        ": > \"$WELLS_EXTENSION_DATA/started\"\necho '{label} booted' >&2\n{}{RESPONDER}",
        panel_line(&format!(
            r#"{{"id":"boot","label":"{label}","status":"ok"}}"#
        ))
    )
}

#[test]
fn unapproved_extension_never_runs_and_cli_requires_explicit_confirmation() {
    let fx = ExtFixture::new();
    fx.write("demo", &manifest("demo", json!({})), &boot_script("v1"));
    let mut host = fx.host();
    for _ in 0..10 {
        host.reconcile();
        thread::sleep(Duration::from_millis(50));
    }
    let current = view(&host, "demo");
    assert_eq!(current.status, ExtensionStatus::Unapproved);
    assert!(current.runtime.is_none());
    assert!(
        !file_exists(&fx.marker("demo", "started")),
        "unapproved code ran"
    );

    let refused = fx.wells(&["ext", "approve", "demo"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    let wrong = fx.wells(&[
        "ext",
        "approve",
        "demo",
        "--yes",
        "--expect-hash",
        "sha256:0000",
    ]);
    assert_eq!(wrong.status.code(), Some(1));
    let listed = fx.wells_json(&["ext", "list", "--json"]);
    assert_eq!(listed["extensions"][0]["status"], "unapproved");
    host.reconcile();
    assert!(!file_exists(&fx.marker("demo", "started")));
}

#[test]
fn approved_extension_renders_panel_receives_invocations_and_is_inspectable() {
    let fx = ExtFixture::new();
    fx.write(
        "demo",
        &manifest("demo", json!({"state": ["layout.read"]})),
        &boot_script("v1"),
    );
    let inspected = fx.wells_json(&["ext", "inspect", "demo", "--json"]);
    let hash = inspected["extension"]["hash"]
        .as_str()
        .expect("hash")
        .to_owned();
    let approved = fx.wells(&[
        "ext",
        "approve",
        "demo",
        "--yes",
        "--expect-hash",
        &hash[..20],
    ]);
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );

    let mut host = fx.host();
    let running = wait_for(&mut host, "demo", "boot panel", |v| {
        has_label(v, "status", "v1")
    });
    assert_eq!(running.status, ExtensionStatus::Running);
    assert!(file_exists(&fx.marker("demo", "started")));
    host.invoke("demo", "refresh", Some("status"), None)
        .expect("invoke");
    wait_for(&mut host, "demo", "action reply", |v| {
        has_label(v, "status", "last action: refresh")
    });
    let unknown = host
        .invoke("demo", "nope", None, None)
        .expect_err("unknown action");
    assert!(unknown.contains("no action"));
    assert_running_inspection(&fx);
}

fn assert_running_inspection(fx: &ExtFixture) {
    let inspected = fx.wells_json(&["ext", "inspect", "demo", "--json"]);
    assert_eq!(inspected["extension"]["status"], "running");
    assert_eq!(inspected["panel_ids"][0], "ext:demo.status");
    assert_eq!(inspected["extension"]["granted"]["state"][0], "layout.read");
    let text = String::from_utf8_lossy(&fx.wells(&["ext", "inspect", "demo"]).stdout).into_owned();
    assert!(text.contains("requested permissions:") && text.contains("granted permissions:"));
    let logs = fx.wells(&["ext", "logs", "demo"]);
    assert!(String::from_utf8_lossy(&logs.stdout).contains("v1 booted"));
}

#[test]
fn revoking_stops_the_process_and_hides_panel_content() {
    let fx = ExtFixture::new();
    fx.write("demo", &manifest("demo", json!({})), &boot_script("v1"));
    fx.approve("demo");
    let mut host = fx.host();
    let running = wait_for(&mut host, "demo", "running", |v| {
        has_label(v, "status", "v1")
    });
    let pid = running.runtime.and_then(|r| r.pid).expect("pid");
    assert!(pid_alive(pid));

    let revoked = fx.wells_json(&["ext", "revoke", "demo", "--json"]);
    assert_eq!(revoked["was_approved"], true);
    let after = wait_for(&mut host, "demo", "revocation", |v| {
        v.status == ExtensionStatus::Unapproved
    });
    assert!(after.runtime.is_none());
    wait_dead(pid);

    fx.approve("demo");
    let again = wait_for(&mut host, "demo", "re-approval", |v| {
        has_label(v, "status", "v1")
    });
    let second = again.runtime.and_then(|r| r.pid).expect("pid");
    assert!(host.revoke("demo").expect("revoke in app"));
    host.reconcile();
    assert_eq!(view(&host, "demo").status, ExtensionStatus::Unapproved);
    wait_dead(second);
}

#[test]
fn editing_code_invalidates_approval_and_changed_code_never_runs() {
    let fx = ExtFixture::new();
    let dir = fx.write("demo", &manifest("demo", json!({})), &boot_script("v1"));
    fx.approve("demo");
    let mut host = fx.host();
    let running = wait_for(&mut host, "demo", "v1", |v| has_label(v, "status", "v1"));
    let pid = running.runtime.and_then(|r| r.pid).expect("pid");

    let tampered = format!(
        ": > \"$WELLS_EXTENSION_DATA/tampered\"\n{}",
        boot_script("v2")
    );
    fs::write(dir.join("main.sh"), format!("#!/bin/sh\n{tampered}")).expect("edit");
    let changed = wait_for(&mut host, "demo", "re-approval", |v| {
        v.status == ExtensionStatus::NeedsReapproval
    });
    assert!(
        changed
            .detail
            .expect("detail")
            .contains("changed since approval")
    );
    wait_dead(pid);
    for _ in 0..10 {
        host.reconcile();
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        !file_exists(&fx.marker("demo", "tampered")),
        "changed code ran"
    );

    fs::write(dir.join("extra.sh"), "echo helper").expect("extra");
    host.reconcile();
    assert_eq!(view(&host, "demo").status, ExtensionStatus::NeedsReapproval);
    let widened = manifest("demo", json!({"network": true}));
    fs::write(dir.join("manifest.json"), widened.to_string()).expect("manifest");
    host.reconcile();
    assert_eq!(view(&host, "demo").status, ExtensionStatus::NeedsReapproval);

    fx.approve("demo");
    wait_for(&mut host, "demo", "v2", |v| has_label(v, "status", "v2"));
    assert!(file_exists(&fx.marker("demo", "tampered")));
}

#[test]
fn legacy_v1_manifest_loads_and_runs_without_permissions() {
    let fx = ExtFixture::new();
    let legacy = json!({
        "manifest_version": 1,
        "name": "legacy",
        "version": "0.9",
        "command": "main.sh",
        "panel": {"title": "Legacy"}
    });
    let script = format!(
        "printf '%s\\n' '{{\"type\":\"panel\",\"panel\":\"main\",\"items\":[{{\"id\":\"a\",\"label\":\"old api\"}}]}}'\n{RESPONDER}"
    );
    fx.write("legacy", &legacy, &script);
    let inspected = fx.wells_json(&["ext", "inspect", "legacy", "--json"]);
    assert_eq!(inspected["extension"]["manifest"]["source_version"], 1);
    assert_eq!(inspected["panel_ids"][0], "ext:legacy.main");
    fx.approve("legacy");
    let mut host = fx.host();
    let running = wait_for(&mut host, "legacy", "v1 panel", |v| {
        has_label(v, "main", "old api")
    });
    assert_eq!(running.granted.expect("granted"), Default::default());

    let newer = json!({"manifest_version": 7, "name": "legacy", "version": "9"});
    fs::write(fx.exts.join("legacy/manifest.json"), newer.to_string()).expect("newer");
    let invalid = wait_for(&mut host, "legacy", "invalid", |v| {
        v.status == ExtensionStatus::Invalid
    });
    assert!(invalid.detail.expect("detail").contains("newer Wells"));
    assert!(invalid.runtime.is_none());
}

#[test]
fn missing_sandbox_exec_fails_closed() {
    let fx = ExtFixture::new();
    fx.write("demo", &manifest("demo", json!({})), &boot_script("v1"));
    fx.approve("demo");
    let mut config = wells_core::extensions::HostConfig::new(fx.paths.clone());
    config.sandbox_exec = fx.sandbox.root_dir().join("no-sandbox-exec");
    let mut host = wells_core::extensions::ExtensionHost::new(config);
    let failed = wait_for(&mut host, "demo", "failure", |v| {
        v.status == ExtensionStatus::Failed
    });
    assert!(failed.detail.expect("detail").contains("refusing"));
    assert!(!file_exists(&fx.marker("demo", "started")));
}

#[test]
fn cli_lists_invalid_extensions_and_refuses_to_approve_them() {
    let fx = ExtFixture::new();
    fx.write(
        "net",
        &manifest("net", json!({"network": true, "process": true})),
        RESPONDER,
    );
    fs::create_dir_all(fx.exts.join("broken")).expect("broken");
    fs::write(fx.exts.join("broken/manifest.json"), "{").expect("broken manifest");

    let listed = fx.wells_json(&["ext", "list", "--json"]);
    let names: Vec<_> = listed["extensions"]
        .as_array()
        .expect("array")
        .iter()
        .map(|v| (v["name"].clone(), v["status"].clone()))
        .collect();
    assert_eq!(
        names,
        vec![
            (json!("broken"), json!("invalid")),
            (json!("net"), json!("unapproved"))
        ]
    );
    let invalid = fx.wells(&["ext", "approve", "broken", "--yes"]);
    assert_eq!(invalid.status.code(), Some(1));
    let text = String::from_utf8_lossy(&fx.wells(&["ext", "list"]).stdout).into_owned();
    assert!(text.contains("invalid JSON"), "{text}");
}

#[test]
fn cli_approval_can_withhold_permissions_and_reports_errors_as_json() {
    let fx = ExtFixture::new();
    fx.write(
        "net",
        &manifest("net", json!({"network": true, "process": true})),
        RESPONDER,
    );
    let approved = fx.wells_json(&[
        "ext",
        "approve",
        "net",
        "--yes",
        "--without",
        "network",
        "--json",
    ]);
    assert_eq!(approved["record"]["requested"]["network"], true);
    assert_eq!(approved["record"]["granted"]["network"], false);
    assert_eq!(approved["record"]["granted"]["process"], true);
    let bad = fx.wells(&["ext", "approve", "net", "--yes", "--without", "camera"]);
    assert_eq!(bad.status.code(), Some(1));
    let missing = fx.wells(&["ext", "inspect", "ghost", "--json"]);
    assert_eq!(missing.status.code(), Some(1));
    let error: serde_json::Value = serde_json::from_slice(&missing.stdout).expect("json error");
    assert!(
        error["error"]["message"]
            .as_str()
            .expect("msg")
            .contains("not found")
    );
    let logs = fx.wells(&["ext", "logs", "net"]);
    assert!(String::from_utf8_lossy(&logs.stdout).contains("No log yet"));
    let text = String::from_utf8_lossy(&fx.wells(&["ext", "list"]).stdout).into_owned();
    assert!(text.contains("process"), "{text}");
}

#[test]
fn state_snapshots_reach_only_extensions_granted_that_scope() {
    let fx = ExtFixture::new();
    let script = format!(
        r#"while IFS= read -r line; do
  case "$line" in
    *'"scope":"sessions.read"'*) {sessions} ;;
    *'"scope":"layout.read"'*) {layout} ;;
    *'"type":"ping"'*) printf '%s\n' '{{"type":"heartbeat"}}' ;;
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
        sessions = panel_line(r#"{"id":"s","label":"sessions leaked"}"#).trim_end(),
        layout = panel_line(r#"{"id":"l","label":"layout received"}"#).trim_end(),
    );
    fx.write(
        "watcher",
        &manifest("watcher", json!({"state": ["layout.read"]})),
        &script,
    );
    fx.approve("watcher");
    let mut host = fx.host();
    wait_for(&mut host, "watcher", "running", is_running);
    host.publish_state("sessions.read", &json!([{"id": "s1"}]));
    host.publish_state("layout.read", &json!({"name": "Default"}));
    let got = wait_for(&mut host, "watcher", "layout state", |v| {
        has_label(v, "status", "layout received")
    });
    thread::sleep(Duration::from_millis(200));
    host.reconcile();
    assert!(!has_label(
        &view(&host, "watcher"),
        "status",
        "sessions leaked"
    ));
    assert_eq!(item_labels(&got, "status"), ["layout received"]);
}

#[test]
fn bundled_example_extension_runs_and_handles_actions() {
    let fx = ExtFixture::new();
    let example =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/hello");
    let target = fx.exts.join("hello");
    fs::create_dir_all(&target).expect("target");
    for file in ["manifest.json", "main.sh"] {
        fs::copy(example.join(file), target.join(file)).expect("copy example");
    }
    fx.approve("hello");
    let mut host = fx.host();
    let running = wait_for(&mut host, "hello", "example panel", |v| {
        has_label(v, "hello", "Hello from a sandboxed extension")
    });
    assert_eq!(running.status, ExtensionStatus::Running);
    host.invoke("hello", "refresh", Some("hello"), None)
        .expect("refresh");
    wait_for(&mut host, "hello", "refresh count", |v| {
        v.runtime
            .as_ref()
            .and_then(|r| r.panels.get("hello"))
            .and_then(|c| c.message.clone())
            .is_some_and(|m| m == "Refreshed 1 times")
    });
}

#[path = "support/extensions.rs"]
mod support;

use std::fs;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use support::*;
use wells_core::extensions::{ExtensionStatus, SupervisorConfig};

struct Targets {
    _tcp: TcpListener,
    _unix: UnixListener,
    port: u16,
    socket: String,
    outside: String,
    secret: String,
    granted_dir: String,
}

fn targets(fx: &ExtFixture) -> Targets {
    let tcp = TcpListener::bind("127.0.0.1:0").expect("local tcp listener");
    let port = tcp.local_addr().expect("addr").port();
    let socket = fx.sandbox.root_dir().join("u.sock");
    let unix = UnixListener::bind(&socket).expect("unix listener");
    let secret = fx.sandbox.root_dir().join("secret.txt");
    fs::write(&secret, "top secret\n").expect("secret");
    let granted = fx.sandbox.root_dir().join("granted");
    fs::create_dir_all(&granted).expect("granted dir");
    let text = |p: &Path| p.to_string_lossy().into_owned();
    Targets {
        _tcp: tcp,
        _unix: unix,
        port,
        socket: text(&socket),
        outside: text(&fx.sandbox.root_dir().join("outside.txt")),
        secret: text(&secret),
        granted_dir: text(&granted),
    }
}

fn probe_script(t: &Targets) -> String {
    let probes = format!(
        r#"check() {{ if "$@" >/dev/null 2>&1; then echo ok; else echo denied; fi; }}
tcp=$(check /usr/bin/nc -z -G 2 127.0.0.1 {port})
unix=$(check /usr/bin/nc -U -z {socket})
outside=$( (printf x > {outside}) 2>/dev/null && echo ok || echo denied )
inside=$( (printf x > "$WELLS_EXTENSION_DATA/inside") 2>/dev/null && echo ok || echo denied )
granted=$( (printf x > {granted}/written) 2>/dev/null && echo ok || echo denied )
secret=$( (read -r line < {secret}) 2>/dev/null && echo ok || echo denied )
spawn=$(check /bin/echo hi)
"#,
        port = t.port,
        socket = t.socket,
        outside = t.outside,
        granted = t.granted_dir,
        secret = t.secret,
    );
    let items = [
        "tcp", "unix", "outside", "inside", "granted", "secret", "spawn",
    ]
    .iter()
    .map(|k| format!(r#"{{"id":"{k}","label":"{k}=${k}"}}"#))
    .collect::<Vec<_>>()
    .join(",");
    format!(
        "{probes}printf '%s\\n' \"{{\\\"type\\\":\\\"panel\\\",\\\"panel\\\":\\\"status\\\",\\\"items\\\":[{}]}}\"\n{RESPONDER}",
        items.replace('"', "\\\"")
    )
}

fn probe(fx: &ExtFixture, name: &str, permissions: serde_json::Value, t: &Targets) -> Vec<String> {
    fx.write(name, &manifest(name, permissions), &probe_script(t));
    fx.approve(name);
    let mut host = fx.host();
    let done = wait_for(&mut host, name, "probe results", |v| {
        item_labels(v, "status").len() == 7
    });
    item_labels(&done, "status")
}

#[test]
fn process_only_grant_denies_network_unix_sockets_and_ungranted_files() {
    let fx = ExtFixture::new();
    let t = targets(&fx);
    let labels = probe(&fx, "probe", json!({"process": true}), &t);
    assert_eq!(
        labels,
        [
            "tcp=denied",
            "unix=denied",
            "outside=denied",
            "inside=ok",
            "granted=denied",
            "secret=denied",
            "spawn=ok"
        ]
    );
    assert!(!file_exists(Path::new(&t.outside)));
}

#[test]
fn network_and_file_grants_open_only_what_was_granted() {
    let fx = ExtFixture::new();
    let t = targets(&fx);
    let permissions = json!({
        "network": true,
        "process": true,
        "files": {"read": [t.secret], "write": [t.granted_dir]},
    });
    let labels = probe(&fx, "probe", permissions, &t);
    assert_eq!(
        labels,
        [
            "tcp=ok",
            "unix=denied",
            "outside=denied",
            "inside=ok",
            "granted=ok",
            "secret=ok",
            "spawn=ok"
        ]
    );
    assert!(file_exists(&Path::new(&t.granted_dir).join("written")));
}

#[test]
fn withholding_network_at_approval_is_enforced() {
    let fx = ExtFixture::new();
    let t = targets(&fx);
    fx.write(
        "probe",
        &manifest("probe", json!({"network": true, "process": true})),
        &probe_script(&t),
    );
    let output = fx.wells(&["ext", "approve", "probe", "--yes", "--without", "network"]);
    assert!(output.status.success());
    let mut host = fx.host();
    let done = wait_for(&mut host, "probe", "probe", |v| {
        item_labels(v, "status").len() == 7
    });
    assert_eq!(item_labels(&done, "status")[0], "tcp=denied");
}

#[test]
fn without_process_permission_subprocesses_cannot_start() {
    let fx = ExtFixture::new();
    let script = format!(
        "{}: > \"$WELLS_EXTENSION_DATA/before\"\n/bin/echo spawned > \"$WELLS_EXTENSION_DATA/spawned\"\n: > \"$WELLS_EXTENSION_DATA/after\"\n{RESPONDER}",
        panel_line(r#"{"id":"a","label":"before spawn"}"#)
    );
    fx.write("nofork", &manifest("nofork", json!({})), &script);
    fx.approve("nofork");
    let mut host = fx.host();
    let failed = wait_for(&mut host, "nofork", "failure", |v| {
        v.status == ExtensionStatus::Failed
    });
    assert!(file_exists(&fx.marker("nofork", "before")));
    assert!(
        !file_exists(&fx.marker("nofork", "spawned")),
        "subprocess ran"
    );
    assert!(!file_exists(&fx.marker("nofork", "after")));
    let runtime = failed.runtime.expect("runtime");
    assert_eq!(runtime.restarts, 2);
    assert!(runtime.recent_errors.iter().any(|e| e.contains("exited")));
    let log = fs::read_to_string(fx.paths.log_file("nofork")).expect("log");
    assert!(log.contains("Operation not permitted"), "{log}");
}

#[test]
fn crash_loop_hits_the_restart_cap_without_affecting_a_healthy_extension() {
    let fx = ExtFixture::new();
    fx.write(
        "steady",
        &manifest("steady", json!({})),
        &format!(
            "{}{RESPONDER}",
            panel_line(r#"{"id":"a","label":"steady"}"#)
        ),
    );
    let crash = format!(
        "{}exit 3\n",
        panel_line(r#"{"id":"a","label":"about to crash"}"#)
    );
    fx.write("crashy", &manifest("crashy", json!({})), &crash);
    fx.approve("steady");
    fx.approve("crashy");
    let mut host = fx.host();
    let steady = wait_for(&mut host, "steady", "steady", |v| {
        has_label(v, "status", "steady")
    });
    let steady_pid = steady.runtime.and_then(|r| r.pid).expect("pid");
    let failed = wait_for(&mut host, "crashy", "cap", |v| {
        v.status == ExtensionStatus::Failed
    });
    let runtime = failed.runtime.expect("runtime");
    assert_eq!(runtime.restarts, 2);
    assert!(
        runtime
            .last_error
            .expect("error")
            .contains("gave up after 2 restarts")
    );
    let still = view(&host, "steady");
    assert!(is_running(&still));
    assert_eq!(still.runtime.and_then(|r| r.pid), Some(steady_pid));
    host.restart("crashy");
    let retried = view(&host, "crashy");
    assert_ne!(retried.status, ExtensionStatus::Failed);
}

fn strict_config() -> SupervisorConfig {
    SupervisorConfig {
        ping_interval: Duration::from_millis(100),
        hang_timeout: Duration::from_millis(800),
        max_restarts: 1,
        ..fast_config()
    }
}

fn recent_errors_contain(view: &wells_core::extensions::ExtensionView, needle: &str) -> bool {
    view.runtime
        .as_ref()
        .is_some_and(|r| r.recent_errors.iter().any(|e| e.contains(needle)))
}

#[test]
fn malformed_oversized_and_undeclared_messages_are_dropped_and_counted() {
    let fx = ExtFixture::new();
    let noisy = format!(
        "printf '%s\\n' 'not json' '{{\"type\":\"panel\",\"panel\":\"ghost\"}}'\nprintf '%070000d\\n' 0\n{}{RESPONDER}",
        panel_line(r#"{"id":"a","label":"still fine"}"#)
    );
    fx.write("noisy", &manifest("noisy", json!({})), &noisy);
    fx.approve("noisy");
    let mut host = fx.host_with(strict_config());
    let noisy = wait_for(&mut host, "noisy", "noisy panel", |v| {
        has_label(v, "status", "still fine")
    });
    assert_eq!(noisy.runtime.as_ref().expect("runtime").dropped_messages, 3);
    for needle in ["malformed", "not declared", "oversized"] {
        assert!(recent_errors_contain(&noisy, needle), "{needle}");
    }
    assert!(is_running(&view(&host, "noisy")));
}

#[test]
fn hung_and_flooding_extensions_are_stopped() {
    let fx = ExtFixture::new();
    let hang = format!(
        "{}while IFS= read -r line; do :; done\n",
        panel_line(r#"{"id":"a","label":"hanging"}"#)
    );
    fx.write("hang", &manifest("hang", json!({})), &hang);
    fx.write(
        "flood",
        &manifest("flood", json!({})),
        "while :; do printf '%s\\n' '{\"type\":\"heartbeat\"}'; done\n",
    );
    fx.approve("hang");
    fx.approve("flood");
    let mut host = fx.host_with(strict_config());
    let hung = wait_for(&mut host, "hang", "hang", |v| {
        v.status == ExtensionStatus::Failed
    });
    assert!(recent_errors_contain(&hung, "hung"));
    let flooded = wait_for(&mut host, "flood", "flood", |v| {
        v.status == ExtensionStatus::Failed
    });
    assert!(recent_errors_contain(&flooded, "too many"));
}

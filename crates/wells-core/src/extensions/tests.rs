use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use serde_json::json;
use wells_test_harness::TestSandbox;

use super::*;

fn v2(extra: serde_json::Value) -> serde_json::Value {
    let mut base = json!({
        "manifest_version": 2,
        "name": "demo",
        "version": "1.0.0",
        "entry": {"path": "main.sh"},
        "panels": [{"id": "status", "title": "Status", "docks": ["right"]}],
        "actions": [{"id": "refresh", "title": "Refresh"}],
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn parse(value: &serde_json::Value) -> Result<Manifest, String> {
    parse_manifest(value.to_string().as_bytes())
}

fn write_extension(root: &Path, name: &str, manifest: &serde_json::Value, script: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("dir");
    fs::write(dir.join("manifest.json"), manifest.to_string()).expect("manifest");
    let entry = dir.join("main.sh");
    fs::write(&entry, script).expect("script");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).expect("chmod");
    dir
}

#[test]
fn v2_manifest_parses_with_defaults() {
    let manifest = parse(&v2(json!({}))).expect("valid");
    assert_eq!(manifest.source_version, 2);
    assert_eq!(manifest.entry.args, Vec::<String>::new());
    assert_eq!(manifest.permissions, Permissions::none());
    assert_eq!(manifest.panels[0].docks, vec![PanelDock::Right]);
    let panel = manifest.panel("status").expect("panel");
    assert_eq!(manifest.panel_actions(panel).len(), 1);
}

#[test]
fn v1_manifest_is_migrated_without_permissions() {
    let legacy = json!({
        "manifest_version": 1,
        "name": "old",
        "version": "0.1",
        "command": "run.sh",
        "args": ["--quiet"],
        "panel": {"title": "Old Panel"}
    });
    let manifest = parse(&legacy).expect("v1");
    assert_eq!(manifest.source_version, 1);
    assert_eq!(manifest.entry.path, "run.sh");
    assert_eq!(manifest.entry.args, vec!["--quiet"]);
    assert_eq!(manifest.panels[0].id, "main");
    assert_eq!(
        manifest.panels[0].docks,
        vec![PanelDock::Right, PanelDock::Left]
    );
    assert!(manifest.actions.is_empty());
    assert_eq!(manifest.permissions, Permissions::none());
}

#[test]
fn newer_and_missing_versions_are_rejected_clearly() {
    let newer = parse(&v2(json!({"manifest_version": 3}))).expect_err("newer");
    assert!(newer.contains("newer Wells"), "{newer}");
    let zero = parse(&v2(json!({"manifest_version": 0}))).expect_err("zero");
    assert!(zero.contains("must be 1 or 2"), "{zero}");
    let mut missing = v2(json!({}));
    missing
        .as_object_mut()
        .expect("obj")
        .remove("manifest_version");
    assert!(
        parse(&missing)
            .expect_err("missing")
            .contains("manifest_version")
    );
    assert!(
        parse_manifest(b"{not json")
            .expect_err("json")
            .contains("invalid JSON")
    );
    let huge = vec![b' '; MAX_MANIFEST_BYTES + 1];
    assert!(parse_manifest(&huge).expect_err("size").contains("KiB"));
}

#[test]
fn manifest_structure_errors_fail_closed() {
    let cases = [
        (json!({"name": "Bad Name"}), "name"),
        (json!({"entry": {"path": "../escape.sh"}}), "entry.path"),
        (json!({"entry": {"path": "/bin/sh"}}), "entry.path"),
        (json!({"unknown": true}), "unknown field"),
        (json!({"version": ""}), "version"),
    ];
    assert_cases(&cases);
}

fn assert_cases(cases: &[(serde_json::Value, &str)]) {
    for (patch, needle) in cases {
        let err = parse(&v2(patch.clone())).expect_err(&patch.to_string());
        assert!(err.contains(needle), "{patch}: {err}");
    }
}

#[test]
fn permission_errors_fail_closed() {
    let cases = [
        (
            json!({"permissions": {"network": true, "camera": true}}),
            "unknown field",
        ),
        (
            json!({"permissions": {"state": ["secrets.read"]}}),
            "unknown state scope",
        ),
        (
            json!({"permissions": {"files": {"read": ["relative/path"]}}}),
            "absolute",
        ),
        (
            json!({"permissions": {"files": {"write": ["/"]}}}),
            "whole file system",
        ),
        (
            json!({"permissions": {"files": {"write": ["~/a/../b"]}}}),
            "`..`",
        ),
        (
            json!({"permissions": {"files": {"read": ["/tmp/\"x"]}}}),
            "quotes",
        ),
    ];
    assert_cases(&cases);
}

#[test]
fn panel_and_action_errors_fail_closed() {
    let cases = [
        (
            json!({"panels": [{"id": "a", "title": "A"}, {"id": "a", "title": "B"}]}),
            "twice",
        ),
        (
            json!({"panels": [{"id": "a", "title": "A", "docks": []}]}),
            "each allowed dock",
        ),
        (
            json!({"panels": [{"id": "a", "title": "A", "actions": ["nope"]}]}),
            "undeclared action",
        ),
        (
            json!({"actions": [{"id": "x", "title": "X"}, {"id": "x", "title": "Y"}]}),
            "twice",
        ),
    ];
    assert_cases(&cases);
}

#[test]
fn permissions_can_be_withheld_per_kind() {
    let requested = Permissions {
        network: true,
        files: FileGrants {
            read: vec!["~/notes".into()],
            write: vec!["/tmp/out".into()],
        },
        process: true,
        state: vec!["sessions.read".into()],
    };
    let withheld: BTreeSet<_> = [PermissionKind::Network, PermissionKind::Process].into();
    let granted = requested.without(&withheld);
    assert!(!granted.network && !granted.process);
    assert_eq!(granted.files, requested.files);
    assert!(granted.is_within(&requested));
    assert!(!requested.is_within(&granted));
    let no_files = requested.without(&[PermissionKind::Files, PermissionKind::State].into());
    assert!(no_files.files.is_empty() && no_files.state.is_empty());
    assert!(PermissionKind::parse("network").is_ok());
    assert!(PermissionKind::parse("camera").is_err());
    let lines = requested.describe().join("\n");
    assert!(lines.contains("network: allowed") && lines.contains("files.read: ~/notes"));
}

fn sample_manifest() -> Manifest {
    parse(&v2(json!({"permissions": {"network": true}}))).expect("manifest")
}

#[test]
fn approval_is_pinned_to_hash_and_permissions() {
    let manifest = sample_manifest();
    assert_eq!(
        evaluate_approval(&manifest, "sha256:aa", None),
        ApprovalState::Unapproved
    );
    let record = new_record(&manifest, "sha256:aa", &BTreeSet::new());
    assert!(matches!(
        evaluate_approval(&manifest, "sha256:aa", Some(&record)),
        ApprovalState::Approved(_)
    ));
    let changed = evaluate_approval(&manifest, "sha256:bb", Some(&record));
    assert!(
        matches!(changed, ApprovalState::NeedsReapproval(ref r) if r.contains("changed since approval"))
    );
    let mut widened = manifest.clone();
    widened.permissions.process = true;
    assert!(matches!(
        evaluate_approval(&widened, "sha256:aa", Some(&record)),
        ApprovalState::NeedsReapproval(ref r) if r.contains("permissions changed")
    ));
    let mut tampered = record.clone();
    tampered.granted.process = true;
    assert!(matches!(
        evaluate_approval(&manifest, "sha256:aa", Some(&tampered)),
        ApprovalState::NeedsReapproval(ref r) if r.contains("more than")
    ));
}

#[test]
fn approval_store_round_trips_revokes_and_fails_closed_on_corruption() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let store = ApprovalStore::new(sandbox.state_dir().join("extensions/approvals.json"));
    assert!(store.load().expect("empty").extensions.is_empty());
    let record = new_record(&sample_manifest(), "sha256:aa", &BTreeSet::new());
    store.approve("demo", record.clone()).expect("approve");
    assert_eq!(store.load().expect("load").extensions["demo"], record);
    let mode = fs::metadata(store.path())
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(store.revoke("demo").expect("revoke"));
    assert!(!store.revoke("demo").expect("again"));
    fs::write(store.path(), "{broken").expect("corrupt");
    assert!(
        store
            .load()
            .expect_err("corrupt")
            .contains("treated as unapproved")
    );
    fs::write(store.path(), r#"{"version": 9, "extensions": {}}"#).expect("future");
    assert!(store.load().expect_err("version").contains("not supported"));
}

#[test]
fn tree_digest_detects_any_content_change_and_rejects_symlinks() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = write_extension(sandbox.root_dir(), "demo", &v2(json!({})), "#!/bin/sh\n");
    let first = digest_tree(&dir).expect("digest");
    assert!(first.hash.starts_with("sha256:"));
    assert_eq!(first.files, 2);
    assert_eq!(digest_tree(&dir).expect("again"), first);
    let fingerprint = fingerprint_tree(&dir).expect("fp");
    fs::create_dir_all(dir.join("lib")).expect("lib");
    fs::write(dir.join("lib/helper.sh"), "echo hi").expect("helper");
    assert_ne!(digest_tree(&dir).expect("changed").hash, first.hash);
    assert_ne!(fingerprint_tree(&dir).expect("fp2"), fingerprint);
    fs::set_permissions(dir.join("lib/helper.sh"), fs::Permissions::from_mode(0o755)).expect("x");
    let exec_hash = digest_tree(&dir).expect("exec").hash;
    fs::set_permissions(dir.join("lib/helper.sh"), fs::Permissions::from_mode(0o644)).expect("x");
    assert_ne!(digest_tree(&dir).expect("noexec").hash, exec_hash);
    std::os::unix::fs::symlink("/etc/hosts", dir.join("link")).expect("symlink");
    assert!(digest_tree(&dir).expect_err("symlink").contains("symlink"));
}

#[test]
fn copy_tree_produces_identical_read_only_snapshot() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = write_extension(sandbox.root_dir(), "demo", &v2(json!({})), "#!/bin/sh\n");
    let snapshot = sandbox.root_dir().join("snap");
    copy_tree(&dir, &snapshot).expect("copy");
    copy_tree(&dir, &snapshot).expect("copy twice");
    assert_eq!(
        digest_tree(&snapshot).expect("a").hash,
        digest_tree(&dir).expect("b").hash
    );
    let mode = fs::metadata(snapshot.join("main.sh"))
        .expect("m")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o500);
    assert_eq!(
        read_shebang(&snapshot.join("main.sh")),
        Some(PathBuf::from("/bin/sh"))
    );
    assert_eq!(read_shebang(&snapshot.join("manifest.json")), None);
}

#[test]
fn catalog_loads_caches_and_reports_errors_per_extension() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir().join("exts");
    let mut catalog = Catalog::default();
    assert!(!catalog.refresh(Some(&root)).expect("missing dir is empty"));
    write_extension(&root, "demo", &v2(json!({})), "#!/bin/sh\n");
    write_extension(&root, "other", &v2(json!({})), "#!/bin/sh\n");
    fs::create_dir_all(root.join(".hidden")).expect("hidden");
    assert!(catalog.refresh(Some(&root)).expect("scan"));
    assert!(catalog.get("demo").expect("demo").load.is_ok());
    let other = catalog.get("other").expect("other");
    assert!(
        other
            .load
            .as_ref()
            .expect_err("name")
            .contains("must match its folder")
    );
    assert!(catalog.get(".hidden").is_none());
    assert!(!catalog.refresh(Some(&root)).expect("cached"));
    fs::write(root.join("demo/main.sh"), "#!/bin/sh\necho changed\n").expect("edit");
    assert!(catalog.refresh(Some(&root)).expect("rescan"));
    fs::remove_file(root.join("demo/main.sh")).expect("rm");
    catalog.refresh(Some(&root)).expect("rescan");
    let err = catalog
        .get("demo")
        .expect("demo")
        .load
        .clone()
        .expect_err("entry");
    assert!(err.contains("does not exist"), "{err}");
}

fn plan(network: bool, process: bool, read: Vec<PathBuf>, write: Vec<PathBuf>) -> SandboxPlan {
    SandboxPlan {
        code_dir: PathBuf::from("/state/ext/demo/run"),
        data_dir: PathBuf::from("/state/ext/demo/data"),
        entry: PathBuf::from("/state/ext/demo/run/main.sh"),
        interpreter: Some(PathBuf::from("/usr/bin/python3")),
        network,
        process,
        read,
        write,
    }
}

#[test]
fn sandbox_profile_denies_by_default_and_adds_only_granted_rules() {
    let minimal = render_profile(&plan(false, false, vec![], vec![]));
    assert!(minimal.starts_with("(version 1)\n(deny default)\n"));
    assert!(minimal.contains("(allow file-read* (subpath \"/state/ext/demo/run\"))"));
    assert!(minimal.contains("(allow file-read* file-write* (subpath \"/state/ext/demo/data\"))"));
    assert!(minimal.contains("(literal \"/state/ext/demo/run/main.sh\")"));
    assert!(minimal.contains("(literal \"/usr/bin/python3\")"));
    for forbidden in [
        "network",
        "process-fork",
        "process-exec*",
        "system-socket",
        "mach-lookup",
    ] {
        assert!(
            !minimal.contains(forbidden),
            "minimal profile has {forbidden}"
        );
    }
    let network = render_profile(&plan(true, false, vec![], vec![]));
    assert!(network.contains("(allow network-outbound (remote ip))"));
    assert!(
        !network.contains("(allow network*)"),
        "unix sockets must stay denied"
    );
    assert!(!network.contains("process-fork"));
    let process = render_profile(&plan(false, true, vec![], vec![]));
    assert!(process.contains("(allow process-fork)\n(allow process-exec*)"));
    assert!(!process.contains("network-outbound"));
    let files = render_profile(&plan(false, false, vec!["/r".into()], vec!["/w".into()]));
    assert!(files.contains("(allow file-read* (subpath \"/r\"))"));
    assert!(files.contains("(allow file-read* file-write* (subpath \"/w\"))"));
    assert!(!files.contains("(subpath \"/r\"))\n(allow file-read* file-write* (subpath \"/r\")"));
}

#[test]
fn sandbox_strings_are_escaped_and_grant_paths_resolved() {
    assert_eq!(sbpl_string(Path::new("/a\"b\\c")), "\"/a\\\"b\\\\c\"");
    let home = Path::new("/Users/someone");
    assert_eq!(
        resolve_grant_path("~/notes", Some(home)).expect("home"),
        PathBuf::from("/Users/someone/notes")
    );
    assert!(
        resolve_grant_path("~/notes", None)
            .expect_err("no home")
            .contains("HOME")
    );
    let tmp = resolve_grant_path("/tmp/wells-missing-grant/x", None).expect("tmp");
    assert_eq!(tmp, PathBuf::from("/private/tmp/wells-missing-grant/x"));
    assert!(
        check_sandbox_exec(Path::new("/nonexistent/sandbox-exec"))
            .expect_err("missing")
            .contains("refusing")
    );
}

#[test]
fn valid_inbound_messages_parse() {
    let panels = vec!["status".to_owned()];
    let ok = parse_inbound(
        br#"{"type":"panel","panel":"status","items":[{"id":"a","label":"A","status":"ok"}]}"#,
        &panels,
    )
    .expect("panel");
    assert!(matches!(ok, Inbound::Panel(ref u) if u.items[0].status == Some(ItemStatus::Ok)));
    assert_eq!(
        parse_inbound(br#"{"type":"pong","seq":3}"#, &panels),
        Ok(Inbound::Pong(3))
    );
    assert_eq!(
        parse_inbound(br#"{"type":"heartbeat"}"#, &panels),
        Ok(Inbound::Heartbeat)
    );
}

#[test]
fn invalid_inbound_messages_are_rejected() {
    let panels = vec!["status".to_owned()];
    let too_many: Vec<_> = (0..=MAX_ITEMS)
        .map(|i| json!({"id": i.to_string(), "label": "x"}))
        .collect();
    let cases = [
        (
            json!({"type":"panel","panel":"other","items":[]}).to_string(),
            "not declared",
        ),
        (
            json!({"type":"panel","panel":"status","items":too_many}).to_string(),
            "more than",
        ),
        (
            json!({"type":"panel","panel":"status","items":[{"id":"","label":"x"}]}).to_string(),
            "empty",
        ),
        (
            json!({"type":"panel","panel":"status","items":[{"id":"a","label":"x\u{1b}[31m"}]})
                .to_string(),
            "control",
        ),
        (
            json!({"type":"panel","panel":"status","extra":1}).to_string(),
            "unknown field",
        ),
        (
            json!({"type":"exec","cmd":"rm"}).to_string(),
            "unknown message type",
        ),
        (json!({"panel":"status"}).to_string(), "string `type`"),
        ("[1,2]".to_owned(), "JSON object"),
        ("{oops".to_owned(), "malformed"),
    ];
    for (line, needle) in cases {
        let err = parse_inbound(line.as_bytes(), &panels).expect_err(&line);
        assert!(err.contains(needle), "{line}: {err}");
    }
    let huge = vec![b'x'; MAX_LINE_BYTES + 1];
    assert!(parse_inbound(&huge, &panels).is_err());
}

#[test]
fn outbound_messages_encode_one_line() {
    let line = encode_outbound(&Outbound::Invoke {
        action: "refresh".into(),
        panel: Some("status".into()),
        item: None,
    });
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    let value: serde_json::Value = serde_json::from_str(&line).expect("json");
    assert_eq!(value["type"], "invoke");
    assert_eq!(value["action"], "refresh");
    let hello = encode_outbound(&Outbound::Hello {
        extension: "demo".into(),
        granted: Permissions::none(),
    });
    assert!(hello.contains("\"protocol\":1"));
}

#[test]
fn rate_limiter_allows_bursts_then_refills() {
    let start = Instant::now();
    let mut limiter = RateLimiter::new(3, 2, start);
    assert!((0..3).all(|_| limiter.allow(start)));
    assert!(!limiter.allow(start));
    assert!(limiter.allow(start + Duration::from_millis(600)));
    assert!(!limiter.allow(start + Duration::from_millis(600)));
}

#[test]
fn restart_backoff_doubles_and_caps() {
    let config = SupervisorConfig {
        max_restarts: 4,
        backoff_base: Duration::from_millis(100),
        backoff_max: Duration::from_millis(250),
        ..SupervisorConfig::default()
    };
    assert_eq!(restart_delay(0, &config), None);
    assert_eq!(restart_delay(1, &config), Some(Duration::from_millis(100)));
    assert_eq!(restart_delay(2, &config), Some(Duration::from_millis(200)));
    assert_eq!(restart_delay(3, &config), Some(Duration::from_millis(250)));
    assert_eq!(restart_delay(4, &config), Some(Duration::from_millis(250)));
    assert_eq!(restart_delay(5, &config), None);
}

#[test]
fn line_reader_drops_oversized_lines_and_keeps_going() {
    let mut input = Vec::new();
    input.extend_from_slice(b"{\"a\":1}\n");
    input.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES + 10));
    input.extend_from_slice(b"\n{\"b\":2}\npartial");
    let (tx, rx) = sync_channel(8);
    let dropped = AtomicU64::new(0);
    read_lines(input.as_slice(), &tx, &dropped);
    drop(tx);
    let events: Vec<_> = rx.iter().collect();
    assert_eq!(
        events,
        vec![
            ReaderEvent::Line(b"{\"a\":1}".to_vec()),
            ReaderEvent::Oversized,
            ReaderEvent::Line(b"{\"b\":2}".to_vec()),
        ]
    );
}

#[test]
fn line_reader_counts_drops_when_the_queue_is_full() {
    let input = b"1\n2\n3\n4\n".to_vec();
    let (tx, rx) = sync_channel(2);
    let dropped = AtomicU64::new(0);
    read_lines(input.as_slice(), &tx, &dropped);
    assert_eq!(rx.try_iter().count(), 2);
    assert_eq!(dropped.load(std::sync::atomic::Ordering::Relaxed), 2);
}

#[test]
fn status_is_derived_from_load_approval_and_runtime() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir().join("exts");
    write_extension(&root, "demo", &v2(json!({})), "#!/bin/sh\n");
    let mut catalog = Catalog::default();
    catalog.refresh(Some(&root)).expect("scan");
    let entry = catalog.get("demo").expect("demo");
    let empty: Result<ApprovalFile, String> = Ok(ApprovalFile::default());
    assert_eq!(
        build_view(entry, &empty, None).status,
        ExtensionStatus::Unapproved
    );
    let corrupt: Result<ApprovalFile, String> = Err("broken".into());
    assert_eq!(
        build_view(entry, &corrupt, None).status,
        ExtensionStatus::Unapproved
    );
    let mut file = ApprovalFile::default();
    let manifest = entry.manifest().expect("m");
    let record = new_record(manifest, entry.hash().expect("h"), &BTreeSet::new());
    file.extensions.insert("demo".into(), record);
    let approved = Ok(file);
    assert_eq!(
        build_view(entry, &approved, None).status,
        ExtensionStatus::Approved
    );
    let runtime = RuntimeSnapshot {
        phase: Phase::Failed,
        last_error: Some("boom".into()),
        ..RuntimeSnapshot::default()
    };
    let view = build_view(entry, &approved, Some(runtime));
    assert_eq!(view.status, ExtensionStatus::Failed);
    assert_eq!(view.detail.as_deref(), Some("boom"));
    assert!(ExtensionStatus::Failed.is_approved() && !ExtensionStatus::Invalid.is_approved());
}

#[test]
fn extensions_dir_resolution_prefers_env() {
    let env = |key: &str| match key {
        ENV_WELLS_EXTENSIONS_DIR => Some("/custom/exts".to_owned()),
        "HOME" => Some("/Users/x".to_owned()),
        _ => None,
    };
    assert_eq!(
        resolve_extensions_dir_with_env(env),
        Some(PathBuf::from("/custom/exts"))
    );
    let home_only = |key: &str| (key == "HOME").then(|| "/Users/x".to_owned());
    assert_eq!(
        resolve_extensions_dir_with_env(home_only),
        Some(PathBuf::from("/Users/x/.config/wells/extensions"))
    );
    assert_eq!(resolve_extensions_dir_with_env(|_| None), None);
    let paths = ExtensionPaths::new(None, Path::new("/state"));
    assert_eq!(
        paths.approvals_file(),
        PathBuf::from("/state/extensions/approvals.json")
    );
    assert_eq!(
        paths.data_dir("demo"),
        PathBuf::from("/state/extensions/demo/data")
    );
}

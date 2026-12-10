use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use wells_core::{LAUNCHD_LABEL, current_uid};
use wells_test_harness::{RecordingStub, StubRule, TestSandbox};

const LAUNCHCTL_NOT_LOADED_EXIT: i32 = 113;
const LAUNCHCTL_BOOTSTRAP_IO_EXIT: i32 = 5;

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn sandbox_plist_path(sandbox: &TestSandbox) -> PathBuf {
    sandbox
        .root_dir()
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

fn run_wells(sandbox: &TestSandbox, stub: &RecordingStub, args: &[&str]) -> Output {
    sandbox
        .command(wells_bin())
        .env("HOME", sandbox.root_dir())
        .env("WELLS_LAUNCHCTL", stub.path())
        .args(args)
        .output()
        .expect("run wells")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "wells failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_plutil_lint(path: &Path) {
    let lint = Command::new("/usr/bin/plutil")
        .arg("-lint")
        .arg(path)
        .output()
        .expect("run plutil -lint");
    assert!(
        lint.status.success(),
        "plutil -lint failed: {}{}",
        String::from_utf8_lossy(&lint.stdout),
        String::from_utf8_lossy(&lint.stderr)
    );
}

fn bootout_call() -> Vec<String> {
    vec![
        "bootout".to_owned(),
        format!("gui/{}/{LAUNCHD_LABEL}", current_uid()),
    ]
}

fn bootstrap_call(plist: &Path) -> Vec<String> {
    vec![
        "bootstrap".to_owned(),
        format!("gui/{}", current_uid()),
        plist.to_string_lossy().into_owned(),
    ]
}

#[test]
fn install_dry_run_prints_lint_clean_plist_and_touches_nothing() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let stub = RecordingStub::create(sandbox.bin_dir(), "launchctl", &[]).expect("stub");
    let plist_path = sandbox_plist_path(&sandbox);
    let plist_arg = plist_path.to_string_lossy().into_owned();

    let out = run_wells(
        &sandbox,
        &stub,
        &[
            "server",
            "install-launchd",
            "--dry-run",
            "--plist-path",
            &plist_arg,
        ],
    );
    assert_success(&out);

    let rendered = sandbox.root_dir().join("dry-run.plist");
    fs::write(&rendered, &out.stdout).expect("write dry-run output");
    assert_plutil_lint(&rendered);

    let xml = String::from_utf8_lossy(&out.stdout);
    assert!(xml.contains(&format!("<string>{LAUNCHD_LABEL}</string>")));
    assert!(xml.contains(&format!("<string>{wells}</string>", wells = wells_bin())));
    assert!(xml.contains(&format!(
        "<string>{}</string>",
        sandbox.socket_path().display()
    )));
    assert!(xml.contains(&format!(
        "<string>{}</string>",
        sandbox.log_dir().join("daemon.log").display()
    )));

    assert!(!plist_path.exists(), "dry run must not write the plist");
    assert!(stub.invocations().expect("calls").is_empty());
}

#[test]
fn install_writes_plist_then_bootout_and_bootstrap_via_stub() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let rules = [StubRule::new(
        "bootout",
        LAUNCHCTL_NOT_LOADED_EXIT,
        "Could not find service",
    )];
    let stub = RecordingStub::create(sandbox.bin_dir(), "launchctl", &rules).expect("stub");
    let plist_path = sandbox_plist_path(&sandbox);
    let plist_arg = plist_path.to_string_lossy().into_owned();

    let out = run_wells(
        &sandbox,
        &stub,
        &[
            "server",
            "install-launchd",
            "--plist-path",
            &plist_arg,
            "--json",
        ],
    );
    assert_success(&out);

    let payload: Value = serde_json::from_slice(&out.stdout).expect("install JSON");
    assert_eq!(payload["action"], "install");
    assert_eq!(payload["dry_run"], false);
    assert_eq!(payload["replaced_existing"], false);
    assert_eq!(payload["plist_path"], plist_arg.as_str());

    assert_plutil_lint(&plist_path);
    assert_eq!(
        stub.invocations().expect("calls"),
        vec![bootout_call(), bootstrap_call(&plist_path)]
    );
}

#[test]
fn install_reports_friendly_error_when_bootstrap_fails() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let rules = [StubRule::new(
        "bootstrap",
        LAUNCHCTL_BOOTSTRAP_IO_EXIT,
        "Bootstrap failed: 5: Input/output error",
    )];
    let stub = RecordingStub::create(sandbox.bin_dir(), "launchctl", &rules).expect("stub");
    let plist_arg = sandbox_plist_path(&sandbox).to_string_lossy().into_owned();

    let out = run_wells(
        &sandbox,
        &stub,
        &["server", "install-launchd", "--plist-path", &plist_arg],
    );
    assert!(
        !out.status.success(),
        "bootstrap failure must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed to install LaunchAgent"), "{stderr}");
    assert!(stderr.contains("Input/output error"), "{stderr}");
}

#[test]
fn uninstall_boots_out_and_removes_plist_even_when_not_loaded() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let rules = [StubRule::new(
        "bootout",
        LAUNCHCTL_NOT_LOADED_EXIT,
        "Could not find service",
    )];
    let stub = RecordingStub::create(sandbox.bin_dir(), "launchctl", &rules).expect("stub");
    let plist_path = sandbox_plist_path(&sandbox);
    let plist_arg = plist_path.to_string_lossy().into_owned();
    fs::create_dir_all(plist_path.parent().expect("parent")).expect("mkdir");
    fs::write(&plist_path, "placeholder").expect("seed plist");

    let dry = run_wells(
        &sandbox,
        &stub,
        &[
            "server",
            "uninstall-launchd",
            "--plist-path",
            &plist_arg,
            "--dry-run",
        ],
    );
    assert_success(&dry);
    assert!(plist_path.exists(), "dry run must keep the plist");
    assert!(stub.invocations().expect("calls").is_empty());

    let out = run_wells(
        &sandbox,
        &stub,
        &[
            "server",
            "uninstall-launchd",
            "--plist-path",
            &plist_arg,
            "--json",
        ],
    );
    assert_success(&out);
    let payload: Value = serde_json::from_slice(&out.stdout).expect("uninstall JSON");
    assert_eq!(payload["was_loaded"], false);
    assert_eq!(payload["plist_removed"], true);
    assert!(!plist_path.exists(), "plist must be removed");
    assert_eq!(stub.invocations().expect("calls"), vec![bootout_call()]);
}

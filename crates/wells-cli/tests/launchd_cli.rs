use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use wells_core::{LAUNCHD_LABEL, current_uid};
use wells_test_harness::{RecordingStub, StubRule, TestSandbox, wait_until};

const LAUNCHCTL_NOT_LOADED_EXIT: i32 = 113;
const LAUNCHCTL_BOOTSTRAP_IO_EXIT: i32 = 5;
const PROMPT_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const SENTINEL_PATH: &str = "/wells-test-sentinel/bin";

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

    let sandbox_path = format!("{SENTINEL_PATH}:/usr/bin:/bin");
    let out = sandbox
        .command(wells_bin())
        .env("HOME", sandbox.root_dir())
        .env("WELLS_LAUNCHCTL", stub.path())
        .env("PATH", &sandbox_path)
        .env("LANG", "en_US.UTF-8")
        .args([
            "server",
            "install-launchd",
            "--dry-run",
            "--plist-path",
            &plist_arg,
        ])
        .output()
        .expect("run wells");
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

    assert!(xml.contains(&format!(
        "<key>PATH</key>\n\t\t<string>{sandbox_path}</string>"
    )));
    assert!(xml.contains("<key>LANG</key>\n\t\t<string>en_US.UTF-8</string>"));
    assert!(xml.contains("<string>--launchd</string>"));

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

async fn wait_for_exit(child: &mut Child) -> Option<ExitStatus> {
    let status = wait_until(
        PROMPT_EXIT_TIMEOUT,
        POLL_INTERVAL,
        "server run to exit",
        || std::future::ready(child.try_wait().ok().flatten()),
    )
    .await
    .ok();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    status
}

fn spawn_server_run(sandbox: &TestSandbox, extra: &[&str]) -> Child {
    sandbox
        .command(wells_bin())
        .args(["server", "run", "--foreground"])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wells server run")
}

#[tokio::test]
async fn launchd_run_exits_zero_when_daemon_already_running_plain_run_fails() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let start = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start");
    assert_success(&start);
    let status: Value = serde_json::from_slice(&start.stdout).expect("start JSON");
    let daemon_pid = status["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(daemon_pid);

    let mut launchd_child = spawn_server_run(&sandbox, &["--launchd"]);
    let launchd_status = wait_for_exit(&mut launchd_child)
        .await
        .expect("--launchd run must exit promptly");
    assert!(
        launchd_status.success(),
        "--launchd must exit 0: {launchd_status}"
    );

    let mut plain_child = spawn_server_run(&sandbox, &[]);
    let plain_status = wait_for_exit(&mut plain_child)
        .await
        .expect("plain run must exit promptly");
    assert!(!plain_status.success(), "plain run must keep failing");

    let stop = sandbox
        .command(wells_bin())
        .args(["server", "stop"])
        .output()
        .expect("run wells server stop");
    assert_success(&stop);
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("zero leaked processes");
}

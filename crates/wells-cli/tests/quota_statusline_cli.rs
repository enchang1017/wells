use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use wells_core::quota::{claude_capture_path, encode_chain};
use wells_test_harness::{TestSandbox, wait_until, write_script};

const PAYLOAD: &str = r#"{"session_id":"s-1","model":{"id":"m"},"rate_limits":{"five_hour":{"used_percentage":21,"resets_at":1766410000},"seven_day":{"used_percentage":64,"resets_at":1766900000}}}"#;

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn run_shell(sandbox: &TestSandbox, command: &str, stdin: &str) -> Output {
    let mut child = sandbox
        .command("/bin/sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn statusline");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("statusline output")
}

fn fake_original(sandbox: &TestSandbox) -> (PathBuf, PathBuf) {
    let seen = sandbox.root_dir().join("original-stdin.json");
    let script = write_script(
        &sandbox.root_dir().join("hooks"),
        "line.sh",
        &format!(
            "cat > '{}'\nprintf 'ORIGINAL %s' \"$1\"\nexit 3",
            seen.display()
        ),
    )
    .expect("fake statusline");
    (script, seen)
}

fn assert_captured(capture: &Path) {
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(capture).expect("capture file")).expect("json");
    assert_eq!(saved["rate_limits"]["five_hour"]["used_percentage"], 21);
    assert_eq!(
        saved["rate_limits"]["seven_day"]["resets_at"],
        1_766_900_000
    );
    assert!(saved["observed_at"].as_i64().expect("observed_at") > 1_700_000_000);
    assert!(saved.get("session_id").is_none());
}

#[test]
fn statusline_saves_limits_and_hands_stdin_to_the_original_command() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (script, seen) = fake_original(&sandbox);
    let capture = claude_capture_path(sandbox.state_dir());
    let original = format!("'{}' arg-one", script.display());
    let command = format!(
        "'{}' quota statusline --out '{}' --chain {}",
        wells_bin(),
        capture.display(),
        encode_chain(&original)
    );
    let out = run_shell(&sandbox, &command, PAYLOAD);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ORIGINAL arg-one");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(fs::read_to_string(&seen).expect("seen stdin"), PAYLOAD);
    assert_captured(&capture);
}

#[test]
fn statusline_without_a_chain_prints_nothing_and_ignores_payloads_without_limits() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let capture = claude_capture_path(sandbox.state_dir());
    let command = format!(
        "'{}' quota statusline --out '{}'",
        wells_bin(),
        capture.display()
    );
    let out = run_shell(&sandbox, &command, r#"{"model":{"id":"m"}}"#);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(!capture.exists());
    let out = run_shell(&sandbox, &command, PAYLOAD);
    assert!(out.status.success() && out.stdout.is_empty());
    assert_captured(&capture);
}

fn start_daemon(sandbox: &mut TestSandbox, home: &Path) -> u32 {
    let out = sandbox
        .command(wells_bin())
        .env("HOME", home)
        .env("WELLS_QUOTA_STATUSLINE", "1")
        .env_remove("CLAUDE_CONFIG_DIR")
        .args(["server", "start", "--json"])
        .output()
        .expect("server start");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("start json");
    let pid = u32::try_from(json["pid"].as_u64().expect("pid")).expect("pid");
    sandbox.track_pgid(pid);
    pid
}

fn spawn_fake_claude(sandbox: &mut TestSandbox, claude: &Path, cwd: &Path) {
    let claude = claude.display().to_string();
    let cwd = cwd.display().to_string();
    let args = [
        "run", "--bg", "--name", "quota", "--cwd", &cwd, "--json", "--", &claude, "--resume", "abc",
    ];
    let out = sandbox
        .run_wells_ok(wells_bin(), &args)
        .expect("run claude");
    let json: Value = serde_json::from_slice(&out.stdout).expect("run json");
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid"));
}

#[tokio::test]
async fn a_wells_launched_claude_gets_a_statusline_that_captures_and_chains() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("home");
    let (script, seen) = fake_original(&sandbox);
    fs::create_dir_all(home.join(".claude")).expect("claude dir");
    let user_settings = serde_json::json!({
        "statusLine": {"type": "command", "command": format!("'{}' from-user", script.display()), "padding": 0}
    });
    fs::write(
        home.join(".claude/settings.json"),
        user_settings.to_string(),
    )
    .expect("settings");
    let args_file = sandbox.root_dir().join("claude-args.txt");
    let claude = write_script(
        &sandbox.root_dir().join("fakebin"),
        "claude",
        &format!(
            "for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}'\nexec sleep 30",
            args_file.display()
        ),
    )
    .expect("fake claude");
    start_daemon(&mut sandbox, &home);
    spawn_fake_claude(&mut sandbox, &claude, &home);
    let args = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "fake claude args",
        || async {
            let text = fs::read_to_string(&args_file).ok()?;
            (text.lines().count() >= 4).then_some(text)
        },
    )
    .await
    .expect("fake claude ran");
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(lines[..3], ["--resume", "abc", "--settings"]);
    let settings: Value = serde_json::from_str(lines[3]).expect("settings json");
    assert_eq!(settings["statusLine"]["padding"], 0);
    let command = settings["statusLine"]["command"].as_str().expect("command");
    let out = run_shell(&sandbox, command, PAYLOAD);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ORIGINAL from-user");
    assert_eq!(fs::read_to_string(&seen).expect("seen"), PAYLOAD);
    assert_captured(&claude_capture_path(sandbox.state_dir()));
    sandbox
        .run_wells_ok(wells_bin(), &["kill", "quota"])
        .expect("kill");
    sandbox.stop_wells_daemon(wells_bin()).expect("stop");
}

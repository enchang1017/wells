use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use wells_test_harness::TestSandbox;

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn compat_dir() -> PathBuf {
    repo_root().join("examples/herdr-compat")
}

fn sandbox_home(sandbox: &TestSandbox) -> PathBuf {
    let home = sandbox.root_dir().join("home");
    fs::create_dir_all(&home).expect("create sandbox HOME");
    home
}

fn sandboxed(sandbox: &TestSandbox, program: &str) -> Command {
    let mut cmd = sandbox.command(program);
    cmd.env("HOME", sandbox_home(sandbox))
        .env("WELLS", wells_bin())
        .current_dir(sandbox.root_dir());
    cmd
}

fn start_daemon(sandbox: &mut TestSandbox) {
    let out = sandboxed(sandbox, wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start");
    assert!(
        out.status.success(),
        "server start failed: {}",
        stderr(&out)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
}

fn stop_daemon(sandbox: &mut TestSandbox) {
    let _ = sandboxed(sandbox, wells_bin())
        .args(["kill", "--all", "--force"])
        .output();
    let out = sandboxed(sandbox, wells_bin())
        .args(["server", "stop", "--json"])
        .output()
        .expect("run wells server stop");
    assert!(out.status.success(), "server stop failed: {}", stderr(&out));
    sandbox
        .assert_no_leaks()
        .expect("no leaked daemon or session process groups");
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn run_script(name: &str) -> String {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    start_daemon(&mut sandbox);
    let script = compat_dir().join(name);
    let out = sandboxed(&sandbox, "/bin/sh")
        .arg(&script)
        .output()
        .expect("run compat script");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    stop_daemon(&mut sandbox);
    assert!(
        out.status.success(),
        "{name} failed ({}):\nstdout:\n{stdout}\nstderr:\n{}",
        out.status,
        stderr(&out)
    );
    assert!(
        !stdout.contains("FAIL"),
        "{name} reported a failure:\n{stdout}"
    );
    stdout
}

fn lines_with_prefix<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    stdout
        .lines()
        .filter(|line| line.starts_with(prefix))
        .collect()
}

fn herdr_operation(line: &str) -> &str {
    let rest = line.split_once(' ').map(|(_, rest)| rest).unwrap_or(line);
    rest.split_once(" -> ").map(|(op, _)| op).unwrap_or(rest)
}

fn assert_ops(stdout: &str, expected: &[&str]) {
    for op in expected {
        assert!(
            stdout
                .lines()
                .any(|line| line.starts_with("ok ") && herdr_operation(line) == *op),
            "missing verified operation {op:?} in:\n{stdout}"
        );
    }
}

fn assert_documented(stdout: &str) {
    let doc = fs::read_to_string(repo_root().join("docs/herdr-migration.md"))
        .expect("read docs/herdr-migration.md")
        .replace("\\|", "|");
    for line in stdout.lines().filter(|line| line.contains(" -> ")) {
        let op = herdr_operation(line);
        assert!(
            doc.contains(op),
            "docs/herdr-migration.md does not mention {op:?}"
        );
    }
}

#[test]
fn compat_terminals_map_run_ls_label_send_read_keys_events_rm() {
    let stdout = run_script("01-terminals.sh");
    assert_ops(
        &stdout,
        &[
            "hc run <cmd>",
            "hc run --bg --name",
            "hc ls",
            "hc label <t> k=v",
            "hc get <t>",
            "hc send <t> <text>",
            "hc read <t> --lines N",
            "hc keys <t> ctrl+c",
            "hc events",
            "hc ls --all",
            "hc rm <t>",
        ],
    );
    assert_documented(&stdout);
}

#[test]
fn compat_children_map_parent_links_supervision_and_reports() {
    let stdout = run_script("02-children.sh");
    assert_ops(
        &stdout,
        &[
            "hc run --bg --parent <t>",
            "hc send $HC_TERMINAL_ID",
            "hc wait --children all",
            "hc parent notes",
            "hc wait --children any",
            "hc wait <t> --output X",
            "hc run --outlive-parent",
            "hc wait <t>",
        ],
    );
    assert_documented(&stdout);
}

#[test]
fn compat_attention_maps_blocked_status_reply_and_draft_safe_delivery() {
    let stdout = run_script("03-attention.sh");
    assert_ops(
        &stdout,
        &[
            "OSC 7501 blocked status",
            "blocked terminals list",
            "hc send refuses blocked",
            "answer a blocked agent",
            "hc send (draft-safe)",
        ],
    );
    assert_eq!(lines_with_prefix(&stdout, "unsupported ").len(), 1);
    assert_documented(&stdout);
}

#[test]
fn compat_templates_and_recovery_map_first_message_and_preservation() {
    let stdout = run_script("04-templates-recovery.sh");
    assert_ops(
        &stdout,
        &[
            "hc templates",
            "hc run <template> <task>",
            "hc keep <t> / run --keep",
            "hc keep recovery",
        ],
    );
    assert_documented(&stdout);
}

#[test]
fn compat_exec_files_machines_and_schema() {
    let stdout = run_script("05-exec-files.sh");
    assert_ops(
        &stdout,
        &[
            "hc exec <cmd>",
            "hc file write|read",
            "hc file edit --old --new",
            "hc machine ls",
            "hc schema",
            "hc server status",
        ],
    );
    assert_documented(&stdout);
}

#[test]
fn compat_cleanup_maps_kill_rm_kill_all_and_team_lifecycle() {
    let stdout = run_script("06-cleanup.sh");
    assert_ops(
        &stdout,
        &[
            "hc kill <t>; hc rm <t>",
            "kill and remove in one step",
            "end every terminal",
            "team lifecycle",
        ],
    );
    assert_documented(&stdout);
}

#[test]
fn compat_desktop_reports_missing_app_and_lists_layout_gaps() {
    let stdout = run_script("07-desktop.sh");
    assert_ops(
        &stdout,
        &["herdr-app without a running app", "diagnose the app"],
    );
    assert_eq!(lines_with_prefix(&stdout, "unsupported ").len(), 4);
    assert_documented(&stdout);
}

#[test]
fn compat_unsupported_herdr_forms_are_rejected_by_the_cli() {
    let stdout = run_script("08-unsupported.sh");
    assert_eq!(lines_with_prefix(&stdout, "renamed ").len(), 5);
    assert_eq!(lines_with_prefix(&stdout, "partial ").len(), 7);
    assert_eq!(lines_with_prefix(&stdout, "unsupported ").len(), 3);
    assert_documented(&stdout);
}

#[test]
fn compat_scripts_refuse_to_run_without_an_isolated_daemon() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let out = Command::new("/bin/sh")
        .arg(compat_dir().join("01-terminals.sh"))
        .env_remove("WELLS_SOCKET")
        .env_remove("WELLS_STATE_DIR")
        .env("WELLS", wells_bin())
        .current_dir(sandbox.root_dir())
        .output()
        .expect("run compat script without sandbox env");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("WELLS_SOCKET must point at an isolated daemon socket"));

    let uid = unsafe { libc::getuid() };
    let out = Command::new("/bin/sh")
        .arg(compat_dir().join("01-terminals.sh"))
        .env("WELLS_SOCKET", format!("/tmp/wells-{uid}/daemon.sock"))
        .env("WELLS_STATE_DIR", sandbox.state_dir())
        .env("WELLS", wells_bin())
        .current_dir(sandbox.root_dir())
        .output()
        .expect("run compat script against default socket");
    assert_eq!(out.status.code(), Some(64));
    assert!(stderr(&out).contains("refusing to run against the default daemon socket"));
}

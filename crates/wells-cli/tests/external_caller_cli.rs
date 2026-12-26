use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use serde_json::{Value, json};
use wells_test_harness::process::is_process_group_alive;
use wells_test_harness::{MockDaemon, TestSandbox, wait_for_file, wait_until_blocking};

const WAIT: Duration = Duration::from_secs(10);

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Caller {
    sandbox: TestSandbox,
    home: PathBuf,
}

impl Caller {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let home = sandbox.root_dir().join("home");
        fs::create_dir_all(&home).expect("home");
        Self { sandbox, home }
    }

    fn command(&self) -> Command {
        let root = self.sandbox.root_dir();
        let mut cmd = self.sandbox.command(wells_bin());
        cmd.current_dir(root)
            .env("HOME", &self.home)
            .env("WELLS_CONFIG_DIR", root.join("config"))
            .env("WELLS_SKILLS_DIR", root.join("personal"))
            .env("WELLS_AGENTS_CONFIG", root.join("agents.json"));
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("run wells")
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).expect("json output")
    }

    fn track_daemon(&mut self) {
        let status = self.json(&["server", "status", "--json"]);
        let pid = status["pid"].as_u64().expect("daemon pid");
        self.sandbox.track_pgid(pid as u32);
    }

    fn stop_daemon(&mut self) {
        self.json(&["server", "stop", "--json"]);
        self.sandbox.assert_no_leaks().expect("zero orphans");
    }
}

fn file_count(dir: &Path) -> usize {
    fs::read_dir(dir).expect("read dir").count()
}

#[test]
fn discover_reports_a_stopped_daemon_without_starting_it() {
    let caller = Caller::new();
    let report = caller.json(&["discover", "--json"]);
    assert_eq!(report["daemon"]["running"], false);
    assert_eq!(
        report["daemon"]["socket"],
        json!(caller.sandbox.socket_path())
    );
    assert!(report["daemon"]["hint"].is_string());
    assert_eq!(report["sessions"], json!([]));
    assert_eq!(report["caller"], json!({"in_wells_session": false}));
    assert_eq!(report["state_dir"], json!(caller.sandbox.state_dir()));

    let inside = caller
        .command()
        .env("WELLS_SESSION_ID", "s-1")
        .args(["discover", "--json"])
        .output()
        .expect("discover");
    assert!(inside.status.success());
    let inside: Value = serde_json::from_slice(&inside.stdout).expect("json");
    assert_eq!(
        inside["caller"],
        json!({"in_wells_session": true, "session_id": "s-1"})
    );

    let plain = caller.run(&["discover"]);
    assert!(plain.status.success());
    assert!(String::from_utf8_lossy(&plain.stdout).contains("not running"));

    assert!(!caller.sandbox.socket_path().exists());
    assert_eq!(file_count(caller.sandbox.state_dir()), 0);
    assert_eq!(file_count(caller.sandbox.log_dir()), 0);
}

#[test]
fn discover_flags_a_daemon_with_another_protocol() {
    let caller = Caller::new();
    let socket = caller.sandbox.socket_path();
    let status = MockDaemon::status_result("99.0.0", "99.0.0", socket);
    let results = BTreeMap::from([
        ("server.status".to_owned(), status),
        ("session.list".to_owned(), json!({"sessions": []})),
    ]);
    let daemon = MockDaemon::start(socket, results).expect("mock daemon");
    let report = caller.json(&["discover", "--json"]);
    assert_eq!(report["daemon"]["running"], true);
    assert_eq!(report["daemon"]["compatible"], false);
    assert_eq!(report["daemon"]["protocol_version"], "99.0.0");
    assert!(report["daemon"]["hint"].is_string());
    assert_eq!(
        daemon.requested_methods(),
        ["server.status", "session.list"]
    );
}

#[test]
fn discover_inside_a_session_reports_that_session() {
    let mut caller = Caller::new();
    let out_file = caller.sandbox.root_dir().join("inside.json");
    let script = format!(
        "'{}' discover --json > '{out}.tmp' && mv '{out}.tmp' '{out}'; exec cat",
        wells_bin(),
        out = out_file.display()
    );
    let run = caller.json(&["run", "--bg", "--json", "--", "sh", "-c", &script]);
    caller.track_daemon();
    let text = wait_for_file(&out_file, WAIT).expect("inside report");
    let report: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(report["daemon"]["running"], true);
    assert_eq!(report["daemon"]["compatible"], true);
    assert_eq!(report["caller"]["in_wells_session"], true);
    assert_eq!(report["caller"]["session_id"], run["session"]["id"]);
    let id = run["session"]["id"].as_str().expect("id");
    caller.json(&["rm", "--force", id, "--json"]);
    caller.stop_daemon();
}

#[test]
fn outside_caller_runs_waits_reads_and_removes_its_own_worker() {
    let mut caller = Caller::new();
    let worktree = caller.sandbox.root_dir().join("wt");
    fs::create_dir_all(&worktree).expect("worktree");
    let script = format!(
        "printf 'RESULT: 3 tests passed\\n'; '{}' report --state done --message 'Tests green'; exec cat",
        wells_bin()
    );
    let cwd = worktree.to_string_lossy().into_owned();
    let run = caller.json(&[
        "run",
        "--bg",
        "--json",
        "--name",
        "friday-fix",
        "--cwd",
        &cwd,
        "--agent",
        "claude",
        "-l",
        "wells.owner=friday",
        "--",
        "sh",
        "-c",
        &script,
    ]);
    caller.track_daemon();
    let id = run["session"]["id"].as_str().expect("id").to_owned();

    let report = caller.json(&["discover", "--json"]);
    let sessions = report["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], json!(id));
    assert_eq!(sessions[0]["name"], "friday-fix");
    assert_eq!(sessions[0]["owner"], "friday");
    assert_eq!(report["caller"]["in_wells_session"], false);

    let waited = caller.run(&[
        "wait",
        &id,
        "--state",
        "done,error,blocked,exited",
        "--timeout",
        "10",
        "--json",
    ]);
    assert!(waited.status.success(), "{waited:?}");
    let report = caller.json(&["discover", "--json"]);
    assert_eq!(report["sessions"][0]["state"], "done");

    let screen = caller.run(&["read", &id, "-n", "80"]);
    let screen = String::from_utf8_lossy(&screen.stdout).into_owned();
    assert!(screen.contains("RESULT: 3 tests passed"), "{screen}");

    let owned = caller.json(&["ls", "-l", "wells.owner=friday", "--json"]);
    let pid = owned["sessions"][0]["process"]["pid"]
        .as_u64()
        .unwrap_or_else(|| panic!("worker pid in {owned}")) as u32;
    assert!(is_process_group_alive(pid));
    caller.json(&["rm", "--force", &id, "--json"]);
    wait_until_blocking(WAIT, "worker process group is gone", || {
        !is_process_group_alive(pid)
    })
    .expect("worker gone");
    let report = caller.json(&["discover", "--json"]);
    assert_eq!(report["sessions"], json!([]));
    caller.stop_daemon();
}

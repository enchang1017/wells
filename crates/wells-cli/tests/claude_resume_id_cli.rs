use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::quota::claude_capture_path;
use wells_core::resume_recovery::encode_claude_project;
use wells_test_harness::{TestSandbox, wait_until, write_script};

const FIRST_ID: &str = "11111111-aaaa-4aaa-8aaa-111111111111";
const LATEST_ID: &str = "22222222-bbbb-4bbb-8bbb-222222222222";
const TRANSCRIPT_ID: &str = "33333333-cccc-4ccc-8ccc-333333333333";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn wells_json(sandbox: &TestSandbox, args: &[&str]) -> Value {
    let out = sandbox.run_wells_ok(wells_bin(), args).expect("wells");
    serde_json::from_slice(&out.stdout).expect("wells json")
}

fn fake_claude(sandbox: &TestSandbox) -> (PathBuf, PathBuf) {
    let log = sandbox.root_dir().join("claude-runs.log");
    let script = write_script(
        &sandbox.root_dir().join("fakebin"),
        "claude",
        &format!(
            "printf '%s|%s\\n' \"$PWD\" \"$*\" >> '{}'\nexec sleep 30",
            log.display()
        ),
    )
    .expect("fake claude");
    (script, log)
}

fn spawn_claude(sandbox: &mut TestSandbox, claude: &Path, name: &str, cwd: &Path) -> String {
    let cwd = cwd.display().to_string();
    let claude = claude.display().to_string();
    let json = wells_json(
        sandbox,
        &[
            "run", "--bg", "--name", name, "--cwd", &cwd, "--json", "--", &claude,
        ],
    );
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid"));
    json["session"]["id"].as_str().expect("id").to_owned()
}

fn spawn_member(sandbox: &mut TestSandbox, claude: &Path, cwd: &Path) {
    let cwd = cwd.display().to_string();
    let claude = claude.display().to_string();
    let json = wells_json(
        sandbox,
        &[
            "team", "spawn", "crew", "--agent", "claude", "--name", "coder", "--cwd", &cwd,
            "--json", "--", &claude,
        ],
    );
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid"));
}

fn statusline(sandbox: &TestSandbox, wells_id: &str, claude_id: &str) -> Output {
    let capture = claude_capture_path(sandbox.state_dir());
    let mut child = sandbox
        .command(wells_bin())
        .args(["quota", "statusline", "--out"])
        .arg(&capture)
        .env("WELLS_SESSION_ID", wells_id)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn statusline");
    let payload = json!({ "session_id": claude_id, "cwd": "/ignored" }).to_string();
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("statusline output")
}

async fn wait_for_record_hash(sandbox: &TestSandbox, wells_id: &str, expected: &str) {
    let path = sandbox
        .state_dir()
        .join("sessions")
        .join(format!("{wells_id}.json"));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "record carries the Claude session id",
        || async {
            let record: Value = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
            (record["meta"]["agent_session_hash"].as_str() == Some(expected)).then_some(())
        },
    )
    .await
    .expect("hash persisted on disk");
}

fn write_transcript(sandbox: &TestSandbox, cwd: &Path) {
    let cwd = fs::canonicalize(cwd)
        .expect("real cwd")
        .display()
        .to_string();
    let dir = sandbox
        .claude_config_dir()
        .join("projects")
        .join(encode_claude_project(&cwd));
    fs::create_dir_all(&dir).expect("project dir");
    let line = json!({"type":"user","sessionId":TRANSCRIPT_ID,"cwd":cwd,
        "timestamp":"2026-01-01T00:00:00.000Z","message":{"role":"user","content":"hi"}});
    fs::write(
        dir.join(format!("{TRANSCRIPT_ID}.jsonl")),
        format!("{line}\n"),
    )
    .expect("jsonl");
}

fn start_daemon(sandbox: &mut TestSandbox) {
    let json = wells_json(sandbox, &["server", "start", "--json"]);
    sandbox.track_pgid(u32::try_from(json["pid"].as_u64().expect("pid")).expect("pid"));
}

async fn wait_for_runs(log: &Path, count: usize) -> Vec<String> {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "fake claude runs",
        || async {
            let text = fs::read_to_string(log).ok()?;
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            (lines.len() >= count).then_some(lines)
        },
    )
    .await
    .expect("fake claude ran")
}

#[tokio::test]
async fn statusline_binds_the_claude_id_and_team_revive_resumes_it() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (claude, log) = fake_claude(&sandbox);
    let repo = sandbox.root_dir().join("repo");
    let other = sandbox.root_dir().join("other");
    fs::create_dir_all(&repo).expect("repo");
    fs::create_dir_all(&other).expect("other");
    start_daemon(&mut sandbox);
    let planner = spawn_claude(&mut sandbox, &claude, "planner", &repo);
    let repo_arg = repo.display().to_string();
    wells_json(
        &sandbox,
        &[
            "team", "create", "crew", "--lead", "planner", "--cwd", &repo_arg, "--json",
        ],
    );
    spawn_member(&mut sandbox, &claude, &other);
    wait_for_runs(&log, 2).await;

    assert!(statusline(&sandbox, &planner, FIRST_ID).status.success());
    wait_for_record_hash(&sandbox, &planner, FIRST_ID).await;
    let out = statusline(&sandbox, &planner, LATEST_ID);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    wait_for_record_hash(&sandbox, &planner, LATEST_ID).await;
    let marker = sandbox
        .state_dir()
        .join("quota/claude-sessions")
        .join(format!("{planner}.json"));
    assert_eq!(
        fs::read_to_string(&marker).expect("marker").trim(),
        format!("\"{LATEST_ID}\"")
    );
    write_transcript(&sandbox, &other);

    sandbox.stop_wells_daemon(wells_bin()).expect("stop");
    let same = statusline(&sandbox, &planner, LATEST_ID);
    assert!(same.status.success() && same.stderr.is_empty(), "{same:?}");
    let offline = statusline(&sandbox, &planner, FIRST_ID);
    assert!(offline.status.success() && offline.stdout.is_empty());
    assert!(String::from_utf8_lossy(&offline.stderr).contains("cannot save the Claude session id"));
    start_daemon(&mut sandbox);
    let revived = wells_json(&sandbox, &["team", "revive", "crew", "--json"]);
    let commands: Vec<&Value> = revived["revived"]
        .as_array()
        .expect("revived")
        .iter()
        .map(|item| &item["command"])
        .collect();
    let claude_arg = claude.display().to_string();
    assert_eq!(
        commands,
        vec![
            &json!([claude_arg, "--resume", LATEST_ID]),
            &json!([claude_arg, "--resume", TRANSCRIPT_ID]),
        ],
        "{revived}"
    );
    assert_eq!(revived["started_fresh"], json!([]));
    for item in revived["revived"].as_array().expect("revived") {
        let pid = item["session"]["process"]["pid"].as_u64().expect("pid");
        sandbox.track_pgid(u32::try_from(pid).expect("pid"));
    }
    let runs = wait_for_runs(&log, 4).await;
    let repo = fs::canonicalize(&repo).expect("real repo");
    let other = fs::canonicalize(&other).expect("real other");
    assert!(
        runs.contains(&format!("{}|--resume {LATEST_ID}", repo.display())),
        "{runs:?}"
    );
    assert!(
        runs.contains(&format!("{}|--resume {TRANSCRIPT_ID}", other.display())),
        "{runs:?}"
    );
    sandbox.stop_wells_daemon(wells_bin()).expect("stop");
}

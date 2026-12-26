use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use wells_core::provider_history::format_utc_minutes;
use wells_test_harness::{TestSandbox, wait_until, write_script};

const LIVE_ID: &str = "0199aaaa-1111-7111-8111-111111111111";
const ROLLOUT_ID: &str = "0199bbbb-2222-7222-8222-222222222222";
const HOLD_FILE: &str = ".hold-rollout";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn wells_json(sandbox: &TestSandbox, args: &[&str]) -> Value {
    let out = sandbox.run_wells_ok(wells_bin(), args).expect("wells");
    serde_json::from_slice(&out.stdout).expect("wells json")
}

fn fake_codex(sandbox: &TestSandbox) -> (PathBuf, PathBuf) {
    let log = sandbox.root_dir().join("codex-runs.log");
    let script = write_script(
        &sandbox.root_dir().join("fakebin"),
        "codex",
        &format!(
            "printf '%s|%s\\n' \"$PWD\" \"$*\" >> '{}'\n\
             if [ -f {HOLD_FILE} ]; then exec 3>>\"$(cat {HOLD_FILE})\"; fi\n\
             exec sleep 30",
            log.display()
        ),
    )
    .expect("fake codex");
    (script, log)
}

fn today_dir(sandbox: &TestSandbox) -> PathBuf {
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("ms");
    let day = format_utc_minutes(now)[..10].replace('-', "/");
    let dir = sandbox.codex_home().join("sessions").join(day);
    fs::create_dir_all(&dir).expect("day dir");
    dir
}

fn write_rollout(sandbox: &TestSandbox, id: &str, cwd: &Path) -> PathBuf {
    let cwd = fs::canonicalize(cwd).expect("real cwd");
    let path = today_dir(sandbox).join(format!("rollout-2026-12-25T10-00-00-{id}.jsonl"));
    let meta = json!({"type":"session_meta","payload":{"id":id,"cwd":cwd,"source":"cli"}});
    fs::write(&path, format!("{meta}\n")).expect("rollout");
    path
}

fn start_daemon(sandbox: &mut TestSandbox) {
    let out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .env("WELLS_CODEX_ID_SWEEP_MS", "100")
        .output()
        .expect("server start");
    assert!(out.status.success(), "{out:?}");
    let json: Value = serde_json::from_slice(&out.stdout).expect("start json");
    sandbox.track_pgid(u32::try_from(json["pid"].as_u64().expect("pid")).expect("pid"));
}

fn track(sandbox: &mut TestSandbox, session: &Value) {
    let pid = session["process"]["pid"].as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid"));
}

fn spawn_lead(sandbox: &mut TestSandbox, codex: &Path, cwd: &Path) -> String {
    let (cwd, codex) = (cwd.display().to_string(), codex.display().to_string());
    let json = wells_json(
        sandbox,
        &[
            "run", "--bg", "--name", "planner", "--cwd", &cwd, "--json", "--", &codex,
        ],
    );
    track(sandbox, &json["session"]);
    wells_json(
        sandbox,
        &[
            "team", "create", "crew", "--lead", "planner", "--cwd", &cwd, "--json",
        ],
    );
    json["session"]["id"].as_str().expect("id").to_owned()
}

fn spawn_member(sandbox: &mut TestSandbox, codex: &Path, cwd: &Path) {
    let (cwd, codex) = (cwd.display().to_string(), codex.display().to_string());
    let json = wells_json(
        sandbox,
        &[
            "team", "spawn", "crew", "--agent", "codex", "--name", "coder", "--cwd", &cwd,
            "--json", "--", &codex,
        ],
    );
    track(sandbox, &json["session"]);
}

async fn wait_for_record_hash(sandbox: &TestSandbox, wells_id: &str, expected: &str) {
    let path = sandbox
        .state_dir()
        .join("sessions")
        .join(format!("{wells_id}.json"));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "record carries the Codex session id",
        || async {
            let record: Value = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
            (record["meta"]["agent_session_hash"].as_str() == Some(expected)).then_some(())
        },
    )
    .await
    .expect("hash persisted on disk");
}

async fn wait_for_runs(log: &Path, count: usize) -> Vec<String> {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "fake codex runs",
        || async {
            let text = fs::read_to_string(log).ok()?;
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            (lines.len() >= count).then_some(lines)
        },
    )
    .await
    .expect("fake codex ran")
}

#[tokio::test]
async fn open_rollout_binds_the_codex_id_and_team_revive_resumes_both_members() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (codex, log) = fake_codex(&sandbox);
    let repo = sandbox.root_dir().join("repo");
    let other = sandbox.root_dir().join("other");
    fs::create_dir_all(&repo).expect("repo");
    fs::create_dir_all(&other).expect("other");
    let held = write_rollout(&sandbox, LIVE_ID, &repo);
    fs::write(repo.join(HOLD_FILE), held.display().to_string()).expect("hold file");
    start_daemon(&mut sandbox);
    let planner = spawn_lead(&mut sandbox, &codex, &repo);
    spawn_member(&mut sandbox, &codex, &other);
    wait_for_runs(&log, 2).await;
    wait_for_record_hash(&sandbox, &planner, LIVE_ID).await;
    write_rollout(&sandbox, ROLLOUT_ID, &other);

    sandbox.stop_wells_daemon(wells_bin()).expect("stop");
    start_daemon(&mut sandbox);
    let revived = wells_json(&sandbox, &["team", "revive", "crew", "--json"]);
    let items = revived["revived"].as_array().expect("revived").clone();
    for item in &items {
        track(&mut sandbox, &item["session"]);
    }
    let codex_arg = codex.display().to_string();
    let commands: Vec<&Value> = items.iter().map(|item| &item["command"]).collect();
    assert_eq!(
        commands,
        vec![
            &json!([codex_arg, "resume", LIVE_ID]),
            &json!([codex_arg, "resume", ROLLOUT_ID]),
        ],
        "{revived}"
    );
    assert_eq!(revived["started_fresh"], json!([]));
    let runs = wait_for_runs(&log, 4).await;
    let repo = fs::canonicalize(&repo).expect("real repo");
    let other = fs::canonicalize(&other).expect("real other");
    assert!(
        runs.contains(&format!("{}|resume {LIVE_ID}", repo.display())),
        "{runs:?}"
    );
    assert!(
        runs.contains(&format!("{}|resume {ROLLOUT_ID}", other.display())),
        "{runs:?}"
    );
    sandbox.stop_wells_daemon(wells_bin()).expect("stop");
}

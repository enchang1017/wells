use std::time::Duration;

use serde_json::Value;
use wells_test_harness::{TestSandbox, kill_process_group, wait_until};

const SLEEPER: &str = "sleep 60";
const PRINT_PARENT: &str = "echo parent=$WELLS_PARENT_SESSION_ID.; sleep 60";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn wells_json(sandbox: &TestSandbox, args: &[&str]) -> Value {
    let out = sandbox
        .run_wells_ok(wells_bin(), args)
        .unwrap_or_else(|err| panic!("wells {args:?}: {err}"));
    serde_json::from_slice(&out.stdout).expect("wells JSON")
}

fn track(sandbox: &mut TestSandbox, session: &Value) -> String {
    let pid = session["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
    session["id"].as_str().expect("id").to_owned()
}

fn create_team(sandbox: &mut TestSandbox, team: &str, preserve: bool) -> String {
    let name = format!("{team}-lead");
    let mut args = vec!["run", "--bg", "--no-parent", "--name", &name, "--json"];
    if preserve {
        args.push("--preserve");
    }
    args.extend(["--", "/bin/sh", "-c", SLEEPER]);
    let spawned = wells_json(sandbox, &args);
    let lead = track(sandbox, &spawned["session"]);
    wells_json(
        sandbox,
        &["team", "create", team, "--lead", &lead, "--json"],
    );
    lead
}

fn spawn_worker(sandbox: &mut TestSandbox, team: &str, name: &str) -> Value {
    let spawned = wells_json(
        sandbox,
        &[
            "team",
            "spawn",
            team,
            "--agent",
            "shell",
            "--name",
            name,
            "--json",
            "--",
            "/bin/sh",
            "-c",
            PRINT_PARENT,
        ],
    );
    track(sandbox, &spawned["session"]);
    spawned["session"].clone()
}

fn running(sandbox: &mut TestSandbox, name: &str) -> Value {
    let listed = wells_json(sandbox, &["ls", "--running", "--json"]);
    let session = listed["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|s| s["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("{name} is not running: {listed}"))
        .clone();
    track(sandbox, &session);
    session
}

fn team_record(sandbox: &TestSandbox, team: &str) -> Value {
    wells_json(sandbox, &["team", "status", team, "--json"])["team"].clone()
}

async fn crash_and_restart(sandbox: &mut TestSandbox) {
    let status = wells_json(sandbox, &["server", "status", "--json"]);
    let pid = status["pid"].as_u64().expect("daemon pid") as u32;
    kill_process_group(pid, Duration::ZERO).expect("crash daemon");
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "crashed daemon to stop answering",
        || async {
            let out = sandbox
                .run_wells(wells_bin(), &["server", "status", "--json"])
                .ok()?;
            (!out.status.success()).then_some(())
        },
    )
    .await
    .expect("daemon stopped");
    let started = wells_json(sandbox, &["server", "start", "--json"]);
    sandbox.track_pgid(started["pid"].as_u64().expect("new daemon pid") as u32);
}

async fn assert_parent_env(sandbox: &TestSandbox, worker: &str, parent: &str) {
    let expected = format!("parent={parent}.");
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "worker to print its parent",
        || async {
            let out = sandbox.run_wells(wells_bin(), &["read", worker]).ok()?;
            String::from_utf8_lossy(&out.stdout)
                .contains(&expected)
                .then_some(())
        },
    )
    .await
    .unwrap_or_else(|err| panic!("{worker} must see {expected}: {err}"));
}

async fn assert_bound_to(sandbox: &mut TestSandbox, lead: &str, new_worker: &str) {
    let team = team_record(sandbox, "alpha");
    assert_eq!(team["lead_session_id"].as_str(), Some(lead), "{team}");

    let kept = running(sandbox, "kept-worker");
    assert_eq!(kept["meta"]["parent_session_id"].as_str(), Some(lead));
    assert_eq!(kept["meta"]["role"].as_str(), Some("worker"));
    assert_parent_env(sandbox, "kept-worker", lead).await;

    let spawned = spawn_worker(sandbox, "alpha", new_worker);
    assert_eq!(spawned["meta"]["parent_session_id"].as_str(), Some(lead));
    assert_parent_env(sandbox, new_worker, lead).await;
}

fn finish(sandbox: &mut TestSandbox) {
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("zero orphan leaks");
}

#[tokio::test]
async fn recovered_lead_keeps_its_team_and_children_across_restarts() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let old_lead = create_team(&mut sandbox, "alpha", true);
    let kept = spawn_worker(&mut sandbox, "alpha", "kept-worker");
    let kept_id = kept["id"].as_str().expect("id");
    wells_json(&sandbox, &["preserve", kept_id, "--on", "--json"]);
    let other_lead = create_team(&mut sandbox, "beta", false);

    crash_and_restart(&mut sandbox).await;
    let lead = running(&mut sandbox, "alpha-lead");
    let lead_id = lead["id"].as_str().expect("id").to_owned();
    assert_ne!(lead_id, old_lead);
    assert_eq!(lead["meta"]["role"].as_str(), Some("lead"));
    assert_bound_to(&mut sandbox, &lead_id, "after-first").await;

    let members = team_record(&sandbox, "alpha")["member_session_ids"].to_string();
    assert!(!members.contains(&old_lead), "{members}");
    let other = team_record(&sandbox, "beta");
    assert_eq!(other["lead_session_id"].as_str(), Some(&*other_lead));

    crash_and_restart(&mut sandbox).await;
    let next = running(&mut sandbox, "alpha-lead");
    let next_id = next["id"].as_str().expect("id").to_owned();
    assert_ne!(next_id, lead_id);
    assert_bound_to(&mut sandbox, &next_id, "after-second").await;
    finish(&mut sandbox);
}

#[tokio::test]
async fn recovered_former_lead_does_not_displace_the_promoted_lead() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let former = create_team(&mut sandbox, "alpha", true);
    let worker = spawn_worker(&mut sandbox, "alpha", "kept-worker");
    let worker_id = worker["id"].as_str().expect("id").to_owned();
    wells_json(
        &sandbox,
        &["team", "promote", "alpha", &worker_id, "--json"],
    );

    crash_and_restart(&mut sandbox).await;
    let recovered = running(&mut sandbox, "alpha-lead");
    assert_ne!(recovered["id"].as_str(), Some(&*former));
    assert_eq!(recovered["meta"]["role"].as_str(), Some("worker"));
    let team = team_record(&sandbox, "alpha");
    assert_eq!(team["lead_session_id"].as_str(), Some(&*worker_id));

    let out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "team", "spawn", "alpha", "--agent", "shell", "--json", "--", "/bin/sh", "-c",
                SLEEPER,
            ],
        )
        .expect("team spawn");
    let spawned: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    track(&mut sandbox, &spawned["session"]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains(&worker_id) && stderr.contains("wells team promote"),
        "a dead lead must be reported: {stderr}"
    );
    finish(&mut sandbox);
}

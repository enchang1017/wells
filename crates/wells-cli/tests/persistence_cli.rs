use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use wells_test_harness::{MockDaemon, TestSandbox, kill_process_group, wait_until};

const WELLS_VERSION: &str = wells_core::BINARY_VERSION;

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn event_kinds(human_logs: &str) -> Vec<String> {
    human_logs
        .lines()
        .skip_while(|line| *line != "Events:")
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(1).map(str::to_owned))
        .collect()
}

fn spawn_bg(sandbox: &mut TestSandbox, name: &str, script: &str) -> (String, u32) {
    let out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run", "--bg", "--name", name, "--json", "--", "/bin/sh", "-c", script,
            ],
        )
        .expect("wells run --bg");
    let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    let id = json["session"]["id"].as_str().expect("id").to_owned();
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
    (id, pid)
}

#[test]
fn logs_survive_exit_remove_and_daemon_stop_in_chronological_order() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");
    let work_dir = sandbox.root_dir().join("wk");
    std::fs::create_dir_all(&work_dir).expect("work dir");

    let out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "audit",
                "--cwd",
                &work_dir.to_string_lossy(),
                "--json",
                "--",
                "/bin/sh",
                "-c",
                "read line; exit 7",
            ],
        )
        .expect("spawn audit session");
    let spawn: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    let session_id = spawn["session"]["id"].as_str().expect("id").to_owned();
    sandbox.track_pgid(spawn["session"]["process"]["pid"].as_u64().expect("pid") as u32);

    for (state, message) in [("working", "step 1"), ("blocked", "Approve deploy?")] {
        sandbox
            .run_wells_ok(
                wells_bin(),
                &[
                    "report",
                    "--target",
                    "audit",
                    "--state",
                    state,
                    "--app",
                    "claude",
                    "--message",
                    message,
                ],
            )
            .expect("wells report");
    }
    sandbox
        .run_wells_ok(wells_bin(), &["send", "audit", "go"])
        .expect("wells send");
    sandbox
        .run_wells_ok(
            wells_bin(),
            &["wait", "audit", "--state", "exited", "--timeout", "5"],
        )
        .expect("wells wait exited");
    sandbox
        .run_wells_ok(wells_bin(), &["rm", "audit"])
        .expect("wells rm");
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");

    let logs = sandbox
        .run_wells_ok(wells_bin(), &["logs", "audit"])
        .expect("wells logs while daemon is stopped");
    let text = stdout(&logs);
    assert!(
        text.starts_with(&format!("Session:  {session_id} (audit)\n")),
        "{text}"
    );
    assert!(
        text.contains("Command:  /bin/sh -c 'read line; exit 7'\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("Cwd:      {}\n", work_dir.display())),
        "{text}"
    );
    assert!(text.contains("Process:  exited, exit code 7 at "), "{text}");
    assert!(text.contains("Removed:  "), "{text}");
    assert!(
        text.contains("status_changed  idle -> working app=claude message=\"step 1\""),
        "{text}"
    );
    assert!(
        text.contains("status_changed  working -> blocked app=claude message=\"Approve deploy?\""),
        "{text}"
    );
    assert_eq!(
        event_kinds(&text),
        vec![
            "spawned",
            "status_changed",
            "status_changed",
            "exited",
            "removed"
        ]
    );
    assert!(
        !sandbox.socket_path().exists(),
        "wells logs must not autostart the daemon"
    );

    let json_out = sandbox
        .run_wells_ok(wells_bin(), &["logs", &session_id[..4], "--json"])
        .expect("wells logs --json by id prefix");
    let record: Value = serde_json::from_slice(&json_out.stdout).expect("record JSON");
    assert_eq!(record["id"].as_str(), Some(session_id.as_str()));
    assert_eq!(record["process"]["exit_code"].as_i64(), Some(7));
    assert_eq!(record["cwd"].as_str(), Some(&*work_dir.to_string_lossy()));
    let timestamps: Vec<u64> = record["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|e| e["timestamp_ms"].as_u64().expect("ts"))
        .collect();
    assert!(
        timestamps.windows(2).all(|w| w[0] <= w[1]),
        "{timestamps:?}"
    );
}

#[test]
fn logs_for_unknown_target_fail_with_searched_directory() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let out = sandbox
        .run_wells(wells_bin(), &["logs", "ghost"])
        .expect("run logs");
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("ghost"), "{err}");
    assert!(
        err.contains(&sandbox.state_dir().join("sessions").display().to_string()),
        "{err}"
    );
}

#[tokio::test]
async fn daemon_crash_leaves_session_marked_lost_after_restart() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let daemon_pid = sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");
    let (session_id, _child) = spawn_bg(&mut sandbox, "orphan", "sleep 30");

    kill_process_group(daemon_pid, Duration::from_millis(0)).expect("kill daemon");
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
    .expect("daemon gone");

    sandbox
        .start_wells_daemon(wells_bin())
        .expect("restart daemon");
    let logs = sandbox
        .run_wells_ok(wells_bin(), &["logs", "orphan"])
        .expect("wells logs");
    let text = stdout(&logs);
    assert!(
        text.starts_with(&format!("Session:  {session_id} (orphan)")),
        "{text}"
    );
    assert!(
        text.contains("Process:  exited, outcome unknown at "),
        "{text}"
    );
    assert!(
        text.contains("lost            daemon restarted before the session exit was recorded"),
        "{text}"
    );
    assert_eq!(event_kinds(&text), vec!["spawned", "lost"]);

    sandbox
        .run_wells_ok(wells_bin(), &["server", "stop", "--json"])
        .expect("stop restarted daemon");
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("orphaned session from crashed daemon is reaped with zero leaks");
}

#[test]
fn server_status_reports_protocol_and_binary_versions_without_warning() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let protocol = sandbox
        .run_wells_ok(wells_bin(), &["--protocol-version"])
        .expect("protocol version");
    let status_out = sandbox
        .run_wells_ok(wells_bin(), &["server", "status", "--json"])
        .expect("server status");
    let status: Value = serde_json::from_slice(&status_out.stdout).expect("status JSON");
    assert_eq!(status["binary_version"].as_str(), Some(WELLS_VERSION));
    assert_eq!(
        status["protocol_version"].as_str(),
        Some(stdout(&protocol).trim())
    );
    assert!(
        !stderr(&status_out).contains("warning:"),
        "{}",
        stderr(&status_out)
    );

    let table = sandbox
        .run_wells_ok(wells_bin(), &["server", "status"])
        .expect("server status table");
    assert!(
        stdout(&table).contains(&format!("Binary version:   {WELLS_VERSION}\n")),
        "{}",
        stdout(&table)
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
}

fn mock_results(sandbox: &TestSandbox, protocol: &str, binary: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([
        (
            "server.status".to_owned(),
            MockDaemon::status_result(protocol, binary, sandbox.socket_path()),
        ),
        ("session.list".to_owned(), json!({ "sessions": [] })),
    ])
}

#[test]
fn client_commands_warn_when_daemon_binary_version_differs() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let protocol = stdout(
        &sandbox
            .run_wells_ok(wells_bin(), &["--protocol-version"])
            .expect("protocol version"),
    )
    .trim()
    .to_owned();
    let mock = MockDaemon::start(
        sandbox.socket_path(),
        mock_results(&sandbox, &protocol, "0.0.0-old"),
    )
    .expect("mock daemon");

    let out = sandbox
        .run_wells_ok(wells_bin(), &["ls", "--json", "--no-autostart"])
        .expect("wells ls against old daemon");
    let ls: Value = serde_json::from_slice(&out.stdout).expect("stdout stays valid JSON");
    assert_eq!(ls["sessions"], json!([]));
    let expected = format!(
        "warning: wells CLI version {WELLS_VERSION} differs from running daemon version 0.0.0-old \
         (protocol {protocol} is compatible); restart the daemon to finish upgrading: \
         wells server stop && wells server start\n"
    );
    assert_eq!(stderr(&out), expected);
    assert_eq!(
        mock.requested_methods(),
        vec!["server.status", "session.list"]
    );
}

#[test]
fn server_status_warns_when_daemon_protocol_differs() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let protocol = stdout(
        &sandbox
            .run_wells_ok(wells_bin(), &["--protocol-version"])
            .expect("protocol version"),
    )
    .trim()
    .to_owned();
    let _mock = MockDaemon::start(
        sandbox.socket_path(),
        mock_results(&sandbox, "99.0.0", "99.1.0"),
    )
    .expect("mock daemon");

    let out = sandbox
        .run_wells_ok(wells_bin(), &["server", "status", "--json"])
        .expect("server status against incompatible daemon");
    let status: Value = serde_json::from_slice(&out.stdout).expect("stdout stays valid JSON");
    assert_eq!(status["protocol_version"].as_str(), Some("99.0.0"));
    let expected = format!(
        "warning: wells CLI protocol {protocol} does not match running daemon protocol 99.0.0 \
         (CLI {WELLS_VERSION}, daemon 99.1.0); requests may fail until you restart the daemon: \
         wells server stop && wells server start\n"
    );
    assert_eq!(stderr(&out), expected);
}

#[test]
fn graceful_server_stop_persists_exited_and_second_daemon_preserves_live_session() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start primary daemon");
    let (session_id, _child) = spawn_bg(&mut sandbox, "graceful", "sleep 30");

    // H1 integration check: starting a second daemon on another socket that shares the same
    // WELLS_STATE_DIR must NOT mark the primary daemon's live session as `lost`.
    let second_sock = sandbox.root_dir().join("d2.sock");
    let start_second = sandbox
        .command(wells_bin())
        .args([
            "--socket",
            &second_sock.to_string_lossy(),
            "server",
            "start",
            "--json",
        ])
        .output()
        .expect("start second daemon");
    assert!(
        start_second.status.success(),
        "second daemon start failed: {}",
        stderr(&start_second)
    );
    let second_json: Value =
        serde_json::from_slice(&start_second.stdout).expect("second daemon JSON");
    sandbox.track_pgid(second_json["pid"].as_u64().expect("second pid") as u32);

    let live_logs = sandbox
        .run_wells_ok(wells_bin(), &["logs", "graceful"])
        .expect("logs while primary alive");
    let live_text = stdout(&live_logs);
    assert!(
        live_text.contains("Process:  running (pid "),
        "live session must remain running after second daemon starts:\n{live_text}"
    );
    assert_eq!(event_kinds(&live_text), vec!["spawned"]);

    let stop_second = sandbox
        .command(wells_bin())
        .args(["--socket", &second_sock.to_string_lossy(), "server", "stop"])
        .output()
        .expect("stop second daemon");
    assert!(stop_second.status.success());

    // M1 integration check: graceful `wells server stop` while `graceful` is still running must
    // persist the real `exited` event before daemon exit, so restarting does NOT mark it `lost`.
    sandbox
        .stop_wells_daemon(wells_bin())
        .expect("graceful stop primary daemon");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("restart primary daemon");

    let logs_after = sandbox
        .run_wells_ok(wells_bin(), &["logs", "graceful"])
        .expect("logs after graceful stop + restart");
    let text_after = stdout(&logs_after);
    assert!(
        text_after.starts_with(&format!("Session:  {session_id} (graceful)\n")),
        "{text_after}"
    );
    assert_eq!(
        event_kinds(&text_after),
        vec!["spawned", "exited"],
        "graceful stop must record exited rather than lost:\n{text_after}"
    );
    assert!(
        !text_after.contains("lost"),
        "must not contain lost:\n{text_after}"
    );

    sandbox
        .stop_wells_daemon(wells_bin())
        .expect("stop restarted daemon");
    sandbox.assert_no_leaks().expect("no leaked processes");
}

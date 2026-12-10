use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as TokioCommand;
use wells_core::DaemonClient;
use wells_protocol::{DaemonEvent, EventsSubscribeParams, error_code};
use wells_test_harness::{OscStep, OscTerminator, TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn start_daemon_and_track(sandbox: &mut TestSandbox) -> u32 {
    let start_out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start");
    assert!(
        start_out.status.success(),
        "server start failed: stderr={}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let json: Value = serde_json::from_slice(&start_out.stdout).expect("valid server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
    pid
}

fn stop_daemon_and_assert_clean(sandbox: &mut TestSandbox) {
    let stop_out = sandbox
        .command(wells_bin())
        .args(["server", "stop", "--json"])
        .output()
        .expect("run wells server stop");
    assert!(
        stop_out.status.success(),
        "server stop failed: stderr={}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    sandbox
        .assert_no_leaks()
        .expect("zero orphaned daemon or session processes");
}

fn read_session_plain(sandbox: &TestSandbox, target: &str) -> String {
    let out = sandbox
        .command(wells_bin())
        .args(["read", target])
        .output()
        .expect("run wells read");
    assert!(
        out.status.success(),
        "wells read {target} failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test]
async fn events_stream_captures_full_session_lifecycle_and_osc_transitions() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    // Spawn a lightweight canary session so we can deterministically confirm `wells events --json`
    // has connected and subscribed before spawning the OSC agent (no bare sleep).
    let canary_out = sandbox
        .command(wells_bin())
        .args([
            "run", "--bg", "--name", "canary", "--json", "--", "/bin/sh", "-c", "sleep 30",
        ])
        .output()
        .expect("spawn canary session");
    assert!(
        canary_out.status.success(),
        "spawn canary failed: stderr={}",
        String::from_utf8_lossy(&canary_out.stderr)
    );
    let canary_json: Value = serde_json::from_slice(&canary_out.stdout).expect("canary JSON");
    let canary_pid = canary_json["session"]["process"]["pid"]
        .as_u64()
        .expect("canary pid") as u32;
    sandbox.track_pgid(canary_pid);

    // Start `wells events --json` streaming NDJSON lines from stdout.
    let mut events_cmd = TokioCommand::new(wells_bin());
    events_cmd
        .envs(sandbox.env_vars())
        .args(["events", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut events_child = events_cmd.spawn().expect("spawn wells events --json");
    let events_stdout = events_child.stdout.take().expect("events stdout pipe");
    let mut events_lines = BufReader::new(events_stdout).lines();

    // Wait deterministically until `wells events --json` observes a canary status report.
    let canary_ready_deadline = Instant::now() + Duration::from_secs(5);
    let mut subscribed = false;
    while Instant::now() < canary_ready_deadline {
        let rep = sandbox
            .command(wells_bin())
            .args(["report", "--target", "canary", "--state", "working"])
            .output()
            .expect("report canary working");
        assert!(rep.status.success(), "canary report failed");

        if let Ok(Ok(Some(line))) =
            tokio::time::timeout(Duration::from_millis(80), events_lines.next_line()).await
        {
            let parsed: Value = serde_json::from_str(&line).expect("valid canary NDJSON line");
            if parsed["name"].as_str() == Some("canary") {
                subscribed = true;
                break;
            }
        }
    }
    assert!(
        subscribed,
        "wells events --json did not become ready within 5s"
    );

    // Also open a direct filtered subscription to `canary` to ensure unrelated osc-lifecycle
    // events do not leak into a target-filtered subscription.
    let mut canary_sub = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect filtered client")
        .events_subscribe(&EventsSubscribeParams {
            target: Some("canary".to_owned()),
        })
        .await
        .expect("subscribe filtered to canary");

    // Spawn scripted OSC 7501 mock agent: working -> blocked -> done -> exit(0).
    let steps = vec![
        OscStep::new("working")
            .app("claude")
            .terminator(OscTerminator::St),
        OscStep::new("blocked")
            .app("claude")
            .message("approve-plan")
            .terminator(OscTerminator::Bel)
            .delay_ms(40),
        OscStep::new("done")
            .app("claude")
            .terminator(OscTerminator::St)
            .delay_ms(40),
    ];
    let script = sandbox
        .mock_agents()
        .write_osc_emitter("osc_lifecycle.py", &steps)
        .expect("write osc_lifecycle.py");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "osc-lifecycle",
            "--json",
            "--",
            script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn osc-lifecycle");
    assert!(
        run_out.status.success(),
        "spawn osc-lifecycle failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let osc_id = spawn_json["session"]["id"]
        .as_str()
        .expect("osc session id")
        .to_owned();
    let osc_pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("osc pid") as u32;
    sandbox.track_pgid(osc_pid);

    // Block until the mock agent finishes and exits.
    let wait_out = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "osc-lifecycle",
            "--state",
            "exited",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("wait for osc-lifecycle exit");
    assert!(
        wait_out.status.success(),
        "wells wait exited failed: stderr={}",
        String::from_utf8_lossy(&wait_out.stderr)
    );

    // Remove the exited session so `session_removed` is emitted too.
    let rm_out = sandbox
        .command(wells_bin())
        .args(["rm", "osc-lifecycle", "--json"])
        .output()
        .expect("rm osc-lifecycle");
    assert!(
        rm_out.status.success(),
        "wells rm osc-lifecycle failed: stderr={}",
        String::from_utf8_lossy(&rm_out.stderr)
    );

    // Collect all events belonging to `osc-lifecycle` until `session_removed`.
    let mut osc_events: Vec<DaemonEvent> = Vec::new();
    let collect_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < collect_deadline {
        let remaining = collect_deadline.saturating_duration_since(Instant::now());
        let line = tokio::time::timeout(remaining, events_lines.next_line())
            .await
            .expect("timed out reading NDJSON event from wells events")
            .expect("read stdout line")
            .expect("unexpected EOF from wells events");
        let ev: DaemonEvent =
            serde_json::from_str(&line).expect("NDJSON line must parse as DaemonEvent");
        if ev.session_id().as_str() == osc_id {
            let is_removed = matches!(ev, DaemonEvent::SessionRemoved { .. });
            osc_events.push(ev);
            if is_removed {
                break;
            }
        }
    }

    // Verify exact lifecycle order:
    // spawned -> status(working) -> status(blocked) -> status(done) -> exited -> removed
    assert_eq!(
        osc_events.len(),
        6,
        "expected 6 ordered lifecycle events, got: {osc_events:#?}"
    );
    assert!(matches!(
        &osc_events[0],
        DaemonEvent::SessionSpawned { session, .. }
            if session.id.as_str() == osc_id && session.name.as_deref() == Some("osc-lifecycle")
    ));
    assert!(matches!(
        &osc_events[1],
        DaemonEvent::SessionStatusChanged { previous, current, .. }
            if previous.state == wells_protocol::AgentState::Idle
                && current.state == wells_protocol::AgentState::Working
                && current.app.as_deref() == Some("claude")
    ));
    assert!(matches!(
        &osc_events[2],
        DaemonEvent::SessionStatusChanged { previous, current, .. }
            if previous.state == wells_protocol::AgentState::Working
                && current.state == wells_protocol::AgentState::Blocked
                && current.app.as_deref() == Some("claude")
                && current.message.as_deref() == Some("approve-plan")
    ));
    assert!(matches!(
        &osc_events[3],
        DaemonEvent::SessionStatusChanged { previous, current, .. }
            if previous.state == wells_protocol::AgentState::Blocked
                && current.state == wells_protocol::AgentState::Done
    ));
    assert!(matches!(
        &osc_events[4],
        DaemonEvent::SessionExited {
            exit_code: Some(0),
            signal: None,
            ..
        }
    ));
    assert!(matches!(
        &osc_events[5],
        DaemonEvent::SessionRemoved { session_id, name, .. }
            if session_id.as_str() == osc_id && name.as_deref() == Some("osc-lifecycle")
    ));

    // Verify the `canary`-filtered subscription receives only `canary` events when we remove canary.
    let rm_canary = sandbox
        .command(wells_bin())
        .args(["rm", "canary", "--force", "--json"])
        .output()
        .expect("force rm canary");
    assert!(rm_canary.status.success(), "rm canary failed");

    let mut saw_canary_removed = false;
    for _ in 0..8 {
        let notif = tokio::time::timeout(Duration::from_secs(3), canary_sub.next_event())
            .await
            .expect("canary_sub timeout")
            .expect("canary_sub read")
            .expect("canary_sub event");
        assert_ne!(
            notif.event.session_id().as_str(),
            osc_id,
            "filtered subscription must never receive other session events"
        );
        if matches!(notif.event, DaemonEvent::SessionRemoved { .. }) {
            saw_canary_removed = true;
            break;
        }
    }
    assert!(
        saw_canary_removed,
        "canary_sub should observe canary removal"
    );
    drop(canary_sub);

    // Stopping daemon closes the event stream cleanly so `wells events --json` exits 0.
    stop_daemon_and_assert_clean(&mut sandbox);
    let events_status = tokio::time::timeout(Duration::from_secs(3), events_child.wait())
        .await
        .expect("wells events exit timeout")
        .expect("wait wells events");
    assert!(
        events_status.success(),
        "wells events should exit cleanly on daemon EOF, got: {events_status:?}"
    );
}

#[tokio::test]
async fn wait_returns_immediately_when_already_matched_and_exits_124_on_timeout() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run", "--bg", "--name", "sleeper", "--json", "--", "/bin/sh", "-c", "sleep 30",
        ])
        .output()
        .expect("spawn sleeper");
    assert!(run_out.status.success(), "spawn sleeper failed");
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("sleeper pid") as u32;
    sandbox.track_pgid(pid);

    // 1. Timeout on unchanged state exits with code 124 and JSON timeout payload.
    let started = Instant::now();
    let timeout_out = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "sleeper",
            "--state",
            "blocked",
            "--timeout",
            "0.4",
            "--json",
        ])
        .output()
        .expect("run wells wait timeout");
    let elapsed = started.elapsed();
    assert_eq!(
        timeout_out.status.code(),
        Some(124),
        "expected exit code 124 on timeout, got {:?}; stderr={}",
        timeout_out.status.code(),
        String::from_utf8_lossy(&timeout_out.stderr)
    );
    assert!(
        elapsed >= Duration::from_millis(300) && elapsed < Duration::from_secs(4),
        "unexpected timeout duration: {elapsed:?}"
    );
    let timeout_json: Value =
        serde_json::from_slice(&timeout_out.stdout).expect("timeout JSON output");
    assert_eq!(timeout_json["timed_out"].as_bool(), Some(true));
    assert_eq!(
        timeout_json["error"]["code"].as_i64(),
        Some(i64::from(error_code::TIMEOUT))
    );

    // 2. Human-readable timeout mode also exits 124.
    let human_timeout = sandbox
        .command(wells_bin())
        .args(["wait", "sleeper", "--state", "blocked", "--timeout", "0.2"])
        .output()
        .expect("run wells wait human timeout");
    assert_eq!(human_timeout.status.code(), Some(124));

    // 3. Report `blocked`, then verify `wells wait` returns immediately (both explicit and default states).
    let report_out = sandbox
        .command(wells_bin())
        .args([
            "report",
            "--target",
            "sleeper",
            "--state",
            "blocked",
            "--app",
            "claude",
            "--message",
            "ready-now",
        ])
        .output()
        .expect("report sleeper blocked");
    assert!(report_out.status.success(), "wells report failed");

    let imm_started = Instant::now();
    let imm_out = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "sleeper",
            "--state",
            "blocked",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("run wells wait already matched");
    assert!(
        imm_out.status.success(),
        "already-matched wait failed: stderr={}",
        String::from_utf8_lossy(&imm_out.stderr)
    );
    assert!(
        imm_started.elapsed() < Duration::from_secs(2),
        "already-matched wait should return immediately, took {:?}",
        imm_started.elapsed()
    );
    let imm_json: Value = serde_json::from_slice(&imm_out.stdout).expect("wait JSON");
    assert_eq!(imm_json["matched"].as_str(), Some("blocked"));
    assert_eq!(
        imm_json["session"]["status"]["state"].as_str(),
        Some("blocked")
    );
    assert_eq!(
        imm_json["session"]["status"]["app"].as_str(),
        Some("claude")
    );

    // Default states (no --state flag) also matches blocked immediately.
    let default_out = sandbox
        .command(wells_bin())
        .args(["wait", "sleeper", "--timeout", "5", "--json"])
        .output()
        .expect("run wells wait default states");
    assert!(default_out.status.success());
    let default_json: Value = serde_json::from_slice(&default_out.stdout).expect("default JSON");
    assert_eq!(default_json["matched"].as_str(), Some("blocked"));

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn agent_spawning_agent_orchestration_workflow() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let worker_script = sandbox
        .mock_agents()
        .write_interactive_echo("worker.sh")
        .expect("write interactive echo mock agent");

    // 1. Orchestrator spawns helper agent in the background.
    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "worker",
            "--json",
            "--",
            worker_script.to_str().expect("utf8 worker script path"),
        ])
        .output()
        .expect("spawn worker");
    assert!(
        run_out.status.success(),
        "spawn worker failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("worker pid") as u32;
    sandbox.track_pgid(pid);

    // 2. Wait for helper agent to emit OSC 7501 `blocked`.
    let wait_blocked = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "worker",
            "--state",
            "blocked",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("wait worker blocked");
    assert!(
        wait_blocked.status.success(),
        "wait worker blocked failed: stderr={}",
        String::from_utf8_lossy(&wait_blocked.stderr)
    );
    let blocked_json: Value = serde_json::from_slice(&wait_blocked.stdout).expect("blocked JSON");
    assert_eq!(blocked_json["matched"].as_str(), Some("blocked"));
    assert_eq!(
        blocked_json["session"]["status"]["app"].as_str(),
        Some("mock-interactive")
    );

    // 3. Read output and confirm READY banner is visible.
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "worker output contains READY",
        || {
            let text = read_session_plain(&sandbox, "worker");
            std::future::ready(text.contains("READY").then_some(text))
        },
    )
    .await
    .expect("worker printed READY");

    // 4. Send approval input to the blocked worker and verify echoed response.
    let send_approve = sandbox
        .command(wells_bin())
        .args(["send", "worker", "approve-task", "--json"])
        .output()
        .expect("send approve-task");
    assert!(
        send_approve.status.success(),
        "wells send approve-task failed: stderr={}",
        String::from_utf8_lossy(&send_approve.stderr)
    );

    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "worker output contains ECHO:approve-task",
        || {
            let text = read_session_plain(&sandbox, "worker");
            std::future::ready(text.contains("ECHO:approve-task").then_some(text))
        },
    )
    .await
    .expect("worker echoed approve-task");

    // 5. Instruct worker to finish (`quit`) and wait for `done,exited`.
    let send_quit = sandbox
        .command(wells_bin())
        .args(["send", "worker", "quit", "--json"])
        .output()
        .expect("send quit");
    assert!(
        send_quit.status.success(),
        "wells send quit failed: stderr={}",
        String::from_utf8_lossy(&send_quit.stderr)
    );

    let wait_done = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "worker",
            "--state",
            "done,exited",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("wait worker done,exited");
    assert!(
        wait_done.status.success(),
        "wait worker done,exited failed: stderr={}",
        String::from_utf8_lossy(&wait_done.stderr)
    );
    let done_json: Value = serde_json::from_slice(&wait_done.stdout).expect("done JSON");
    let matched = done_json["matched"].as_str().expect("matched condition");
    assert!(
        matched == "done" || matched == "exited",
        "expected matched done or exited, got {matched:?}"
    );

    // Confirm clean process exit with exit code 0 and BYE output.
    let wait_exited = sandbox
        .command(wells_bin())
        .args([
            "wait",
            "worker",
            "--state",
            "exited",
            "--timeout",
            "5",
            "--json",
        ])
        .output()
        .expect("wait worker exited");
    assert!(wait_exited.status.success(), "wait worker exited failed");
    let exited_json: Value = serde_json::from_slice(&wait_exited.stdout).expect("exited JSON");
    assert_eq!(exited_json["matched"].as_str(), Some("exited"));
    assert_eq!(
        exited_json["session"]["process"]["exit_code"].as_i64(),
        Some(0)
    );

    let final_output = read_session_plain(&sandbox, "worker");
    assert!(
        final_output.contains("BYE"),
        "expected BYE in final output, got: {final_output:?}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

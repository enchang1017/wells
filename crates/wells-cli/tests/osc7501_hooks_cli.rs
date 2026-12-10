use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use wells_core::DaemonClient;
use wells_protocol::AgentState;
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

fn find_session_in_ls(sandbox: &TestSandbox, name: &str) -> Option<Value> {
    let out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ls_json: Value = serde_json::from_slice(&out.stdout).ok()?;
    ls_json["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["name"].as_str() == Some(name))
        .cloned()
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
async fn osc_emitter_streams_working_blocked_byte_split_and_done_transitions() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let steps = vec![
        OscStep::new("working").terminator(OscTerminator::St),
        OscStep::new("blocked")
            .app("claude")
            .message("approve")
            .terminator(OscTerminator::Bel)
            .byte_by_byte(true)
            .delay_ms(300),
        OscStep::new("done")
            .terminator(OscTerminator::St)
            .delay_ms(700),
    ];

    let script = sandbox
        .mock_agents()
        .write_osc_emitter("osc_emitter.py", &steps)
        .expect("write osc_emitter mock agent");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "osc-agent",
            "--json",
            "--",
            script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn osc_emitter");
    assert!(
        run_out.status.success(),
        "wells run osc_emitter failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("osc-agent pid") as u32;
    sandbox.track_pgid(pid);

    let socket_path = sandbox.socket_path().to_path_buf();

    // 1. Observe initial ST `working` state.
    let working_info = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(10),
        "osc-agent to enter working state",
        || {
            let sock = socket_path.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let res = client.session_get("osc-agent").await.ok()?;
                (res.session.status.state == AgentState::Working).then_some(res.session)
            }
        },
    )
    .await
    .expect("osc-agent should transition to working");
    assert_eq!(working_info.status.app, None);
    assert_eq!(working_info.status.message, None);

    // 2. Observe byte-by-byte BEL `blocked` state with app=claude & message=approve.
    let blocked_info = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(10),
        "osc-agent to enter blocked state with app and message",
        || {
            let sock = socket_path.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let res = client.session_get("osc-agent").await.ok()?;
                (res.session.status.state == AgentState::Blocked).then_some(res.session)
            }
        },
    )
    .await
    .expect("osc-agent should transition to blocked");
    assert_eq!(blocked_info.status.app.as_deref(), Some("claude"));
    assert_eq!(blocked_info.status.message.as_deref(), Some("approve"));

    // Verify `wells ls --json` reports the exact same blocked status.
    let ls_blocked = find_session_in_ls(&sandbox, "osc-agent").expect("osc-agent in ls");
    assert_eq!(ls_blocked["status"]["state"].as_str(), Some("blocked"));
    assert_eq!(ls_blocked["status"]["app"].as_str(), Some("claude"));
    assert_eq!(ls_blocked["status"]["message"].as_str(), Some("approve"));

    // 3. Observe final ST `done` state and clean process exit.
    let done_info = wait_until(
        Duration::from_secs(4),
        Duration::from_millis(15),
        "osc-agent to reach done and exit",
        || {
            let sock = socket_path.clone();
            async move {
                let mut client = DaemonClient::connect(&sock).await.ok()?;
                let res = client.session_get("osc-agent").await.ok()?;
                (res.session.status.state == AgentState::Done && res.session.process.is_exited())
                    .then_some(res.session)
            }
        },
    )
    .await
    .expect("osc-agent should reach done and exit");
    assert_eq!(done_info.status.state, AgentState::Done);
    assert_eq!(
        done_info.status.app.as_deref(),
        Some("claude"),
        "app must be preserved across subsequent OSC updates omitting app"
    );
    assert_eq!(
        done_info.status.message, None,
        "stale blocked message must be cleared when subsequent OSC update omits message"
    );

    let ls_done = find_session_in_ls(&sandbox, "osc-agent").expect("osc-agent in ls");
    assert_eq!(ls_done["status"]["state"].as_str(), Some("done"));
    assert_eq!(ls_done["status"]["app"].as_str(), Some("claude"));
    assert!(
        ls_done["status"].get("message").is_none() || ls_done["status"]["message"].is_null(),
        "done status JSON must omit cleared message, got: {}",
        ls_done["status"]
    );

    // Rendered plain output must retain normal step markers and strip raw escape sequences.
    let plain = read_session_plain(&sandbox, "osc-agent");
    assert!(plain.contains("STEP_0:working"), "plain={plain:?}");
    assert!(plain.contains("STEP_1:blocked"), "plain={plain:?}");
    assert!(plain.contains("STEP_2:done"), "plain={plain:?}");
    assert!(!plain.contains('\x1b') && !plain.contains("7501"));

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn probe_agent_receives_osc7501_capability_ack_from_daemon() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let script = sandbox
        .mock_agents()
        .write_probe_agent("probe_agent.py")
        .expect("write probe_agent");

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "probe",
            "--json",
            "--",
            script.to_str().expect("utf8 script path"),
        ])
        .output()
        .expect("spawn probe_agent");
    assert!(
        run_out.status.success(),
        "wells run probe_agent failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("probe pid") as u32;
    sandbox.track_pgid(pid);

    wait_until(
        Duration::from_secs(4),
        Duration::from_millis(20),
        "probe session to exit",
        || {
            let exited = find_session_in_ls(&sandbox, "probe")
                .filter(|s| s["process"]["kind"].as_str() == Some("exited"));
            std::future::ready(exited)
        },
    )
    .await
    .expect("probe session should finish and exit");

    let output = read_session_plain(&sandbox, "probe");
    assert!(
        output.contains("PROBE_ACK_OK"),
        "expected PROBE_ACK_OK in probe output, got: {output:?}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn no_tty_hook_and_explicit_wells_report_update_session_status() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let hook_script = sandbox
        .mock_agents()
        .write_no_tty_hook("no_tty_hook.sh", Path::new(wells_bin()))
        .expect("write no_tty_hook");
    let shell_cmd = format!("\"{}\"; sleep 10", hook_script.display());

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "hook-target",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            &shell_cmd,
        ])
        .output()
        .expect("spawn session running detached no-tty hook");
    assert!(
        run_out.status.success(),
        "wells run hook-target failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("hook-target pid") as u32;
    sandbox.track_pgid(pid);

    // 1. Verify the detached no-TTY hook updated parent session via $WELLS_SESSION_ID.
    let hook_session = wait_until(
        Duration::from_secs(4),
        Duration::from_millis(20),
        "no_tty_hook to report blocked status via WELLS_SESSION_ID",
        || {
            let matched = find_session_in_ls(&sandbox, "hook-target").filter(|s| {
                s["status"]["state"].as_str() == Some("blocked")
                    && s["status"]["app"].as_str() == Some("claude")
                    && s["status"]["message"].as_str() == Some("hook-reported")
            });
            std::future::ready(matched)
        },
    )
    .await
    .expect("detached no-tty hook should update parent session status");
    assert_eq!(hook_session["status"]["state"].as_str(), Some("blocked"));
    assert_eq!(hook_session["status"]["app"].as_str(), Some("claude"));
    assert_eq!(
        hook_session["status"]["message"].as_str(),
        Some("hook-reported")
    );

    // 2. Explicit `wells report --target hook-target --state error --app custom --message boom`.
    let explicit_out = sandbox
        .command(wells_bin())
        .args([
            "report",
            "--target",
            "hook-target",
            "--state",
            "error",
            "--app",
            "custom",
            "--message",
            "boom",
            "--json",
        ])
        .output()
        .expect("run explicit wells report");
    assert!(
        explicit_out.status.success(),
        "explicit wells report failed: stderr={}",
        String::from_utf8_lossy(&explicit_out.stderr)
    );
    let report_json: Value =
        serde_json::from_slice(&explicit_out.stdout).expect("report result JSON");
    assert_eq!(report_json["status"]["state"].as_str(), Some("error"));
    assert_eq!(report_json["status"]["app"].as_str(), Some("custom"));
    assert_eq!(report_json["status"]["message"].as_str(), Some("boom"));

    let updated = find_session_in_ls(&sandbox, "hook-target").expect("hook-target in ls");
    assert_eq!(updated["status"]["state"].as_str(), Some("error"));
    assert_eq!(updated["status"]["app"].as_str(), Some("custom"));
    assert_eq!(updated["status"]["message"].as_str(), Some("boom"));

    // 3. `needs_you` alias normalizes to `blocked`, preserves `app=custom`, clears stale message.
    let alias_out = sandbox
        .command(wells_bin())
        .args([
            "report",
            "--target",
            "hook-target",
            "--state",
            "needs_you",
            "--json",
        ])
        .output()
        .expect("run wells report --state needs_you");
    assert!(alias_out.status.success());
    let alias_json: Value = serde_json::from_slice(&alias_out.stdout).expect("alias JSON");
    assert_eq!(alias_json["status"]["state"].as_str(), Some("blocked"));
    assert_eq!(alias_json["status"]["app"].as_str(), Some("custom"));
    assert!(
        alias_json["status"].get("message").is_none() || alias_json["status"]["message"].is_null()
    );

    // 4. Calling `wells report --state done` without `--target` and without WELLS_SESSION_ID exits non-zero.
    let missing_target_out = sandbox
        .command(wells_bin())
        .env_remove("WELLS_SESSION_ID")
        .args(["report", "--state", "done"])
        .output()
        .expect("run wells report without target or WELLS_SESSION_ID");
    assert!(
        !missing_target_out.status.success(),
        "wells report without target or WELLS_SESSION_ID must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&missing_target_out.stderr);
    assert!(
        stderr.contains("WELLS_SESSION_ID") || stderr.contains("--target"),
        "expected helpful missing target error, got: {stderr:?}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

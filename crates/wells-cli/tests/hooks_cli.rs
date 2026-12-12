use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::RuntimePaths;
use wells_core::activity::{ActivityKind, ActivityState, read_activity};
use wells_test_harness::{TestSandbox, wait_until};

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

fn invoke_hook(
    sandbox: &TestSandbox,
    command: &str,
    session_id: Option<&str>,
    payload: Value,
) -> Child {
    let mut process = sandbox.command("/bin/sh");
    process.env_remove("WELLS_SESSION_ID");
    if let Some(session_id) = session_id {
        process.env("WELLS_SESSION_ID", session_id);
    }
    let mut child = process
        .args(["-c", command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("launch installed hook");
    // The shell may exit before reading when the environment guard rejects the event.
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes());
    child
}

fn expect_hook_success(child: Child) {
    let output = child.wait_with_output().expect("wait for installed hook");
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn hooks_install_merges_idempotently_and_executes_against_live_daemon() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let claude_dir = sandbox.root_dir().join("claude");
    fs::create_dir_all(&claude_dir).expect("create sandbox claude dir");
    let settings_path = claude_dir.join("settings.json");

    let initial_settings = r#"{
  "theme": "dark",
  "permissions": {
    "allow": ["Bash(git status)"]
  },
  "hooks": {
    "Notification": [
      {
        "matcher": "idle_prompt",
        "hooks": [
          {
            "type": "command",
            "command": "echo existing-user-notification"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "",
        "hooks": [
          {
            "type": "command",
            "command": "echo keep-post-tool"
          }
        ]
      }
    ]
  }
}
"#;
    fs::write(&settings_path, initial_settings).expect("seed pre-existing settings.json");

    // 1. Run `wells hooks install claude` first time.
    let first_out = sandbox
        .command(wells_bin())
        .args([
            "hooks",
            "install",
            "claude",
            "--settings-path",
            settings_path.to_str().expect("utf8 settings path"),
            "--wells-bin",
            wells_bin(),
            "--json",
        ])
        .output()
        .expect("run first wells hooks install");
    assert!(
        first_out.status.success(),
        "first hooks install failed: stderr={}",
        String::from_utf8_lossy(&first_out.stderr)
    );
    let first_json: Value =
        serde_json::from_slice(&first_out.stdout).expect("valid first install JSON");
    assert_eq!(first_json["changed"].as_bool(), Some(true));
    assert_eq!(
        first_json["added"].as_array().map(Vec::len),
        Some(8),
        "expected Claude status and activity hooks added"
    );

    // Backup file must exist and contain original user settings verbatim.
    let backup_path = claude_dir.join("settings.json.wells.bak");
    assert!(backup_path.exists(), "expected .wells.bak backup file");
    assert_eq!(
        fs::read_to_string(&backup_path).expect("read backup"),
        initial_settings
    );

    // 2. Run `wells hooks install claude` a second time (must be 100% idempotent).
    let second_out = sandbox
        .command(wells_bin())
        .args([
            "hooks",
            "install",
            "claude",
            "--settings-path",
            settings_path.to_str().expect("utf8 settings path"),
            "--wells-bin",
            wells_bin(),
            "--json",
        ])
        .output()
        .expect("run second wells hooks install");
    assert!(
        second_out.status.success(),
        "second hooks install failed: stderr={}",
        String::from_utf8_lossy(&second_out.stderr)
    );
    let second_json: Value =
        serde_json::from_slice(&second_out.stdout).expect("valid second install JSON");
    assert_eq!(second_json["changed"].as_bool(), Some(false));
    assert_eq!(second_json["unchanged"].as_array().map(Vec::len), Some(8));

    // Verify merged settings JSON structure: user keys/hooks preserved, zero duplicate wells hooks.
    let merged: Value = serde_json::from_str(
        &fs::read_to_string(&settings_path).expect("read merged settings.json"),
    )
    .expect("merged settings must be valid JSON");
    assert_eq!(merged["theme"].as_str(), Some("dark"));
    assert_eq!(
        merged["permissions"]["allow"][0].as_str(),
        Some("Bash(git status)")
    );
    assert_eq!(
        merged["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str(),
        Some("echo keep-post-tool")
    );

    let notif_entries = merged["hooks"]["Notification"]
        .as_array()
        .expect("Notification hooks array");
    assert_eq!(
        notif_entries.len(),
        2,
        "must preserve 1 user hook + 1 wells hook with zero duplicates"
    );
    assert_eq!(
        notif_entries[0]["hooks"][0]["command"].as_str(),
        Some("echo existing-user-notification")
    );

    assert_eq!(
        merged["hooks"]["PreToolUse"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(merged["hooks"]["Stop"].as_array().map(Vec::len), Some(1));

    let installed_notif_cmd = notif_entries[1]["hooks"][0]["command"]
        .as_str()
        .expect("installed wells Notification command")
        .to_owned();

    // 3. Outside a wells session (no WELLS_SESSION_ID), the hook command must exit 0 as a no-op.
    let noop_status = sandbox
        .command("/bin/sh")
        .env_remove("WELLS_SESSION_ID")
        .args(["-c", &installed_notif_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run installed hook outside wells session");
    assert!(
        noop_status.success(),
        "hook command must be a zero-exit no-op outside a wells session"
    );

    // 4. Start live daemon + session, execute installed Notification hook in a detached shell.
    start_daemon_and_track(&mut sandbox);

    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "claude-live",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "sleep 30",
        ])
        .output()
        .expect("spawn claude-live session");
    assert!(
        run_out.status.success(),
        "wells run claude-live failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&run_out.stdout).expect("spawn JSON");
    let session_id = spawn_json["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let pid = spawn_json["session"]["process"]["pid"]
        .as_u64()
        .expect("session pid") as u32;
    sandbox.track_pgid(pid);

    let detached_script = format!("exec </dev/null >/dev/null 2>&1; {installed_notif_cmd}");
    let hook_status = sandbox
        .command("/bin/sh")
        .env("WELLS_SESSION_ID", &session_id)
        .args(["-c", &detached_script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("execute installed Notification hook in detached shell");
    assert!(
        hook_status.success(),
        "detached Notification hook execution must exit 0"
    );

    let blocked = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "claude-live session to transition to blocked via installed hook",
        || {
            let matched = find_session_in_ls(&sandbox, "claude-live").filter(|s| {
                s["status"]["state"].as_str() == Some("blocked")
                    && s["status"]["app"].as_str() == Some("claude")
            });
            std::future::ready(matched)
        },
    )
    .await
    .expect("session should reach blocked state with app=claude");

    assert_eq!(blocked["status"]["state"].as_str(), Some("blocked"));
    assert_eq!(blocked["status"]["app"].as_str(), Some("claude"));
    assert_eq!(
        blocked["status"]["message"].as_str(),
        Some("Needs attention")
    );

    let paths = RuntimePaths::resolve_with_env(
        Some(sandbox.socket_path()),
        wells_core::current_uid(),
        |key| sandbox.env_vars().remove(key),
    )
    .expect("resolve sandbox runtime paths");
    let installed_command = |event: &str| {
        merged["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .expect("installed Wells hook")
    };
    let start = json!({
        "hook_event_name": "SubagentStart",
        "session_id": "claude-parent-id",
        "agent_id": "native-child-id",
        "agent_type": "Explore"
    });
    for invalid in [
        None,
        Some("claude-live"),
        Some(&session_id[..4]),
        Some("../escape"),
    ] {
        expect_hook_success(invoke_hook(
            &sandbox,
            installed_command("SubagentStart"),
            invalid,
            start.clone(),
        ));
    }
    assert!(read_activity(&paths, &session_id).unwrap().is_empty());

    let task = invoke_hook(
        &sandbox,
        installed_command("TaskCompleted"),
        Some(&session_id),
        json!({
            "hook_event_name": "TaskCompleted",
            "session_id": "claude-parent-id",
            "task_id": "1",
            "task_subject": "private task subject",
            "task_description": "private task description"
        }),
    );
    let teammate = invoke_hook(
        &sandbox,
        installed_command("TeammateIdle"),
        Some(&session_id),
        json!({
            "hook_event_name": "TeammateIdle",
            "session_id": "claude-parent-id",
            "teammate_name": "researcher"
        }),
    );
    expect_hook_success(invoke_hook(
        &sandbox,
        installed_command("SubagentStart"),
        Some(&session_id),
        start,
    ));
    expect_hook_success(task);
    expect_hook_success(teammate);
    let observed = read_activity(&paths, &session_id).expect("read concurrent observations");
    assert_eq!(observed.len(), 3);
    let child = observed
        .iter()
        .find(|a| a.kind == ActivityKind::Subagent)
        .unwrap();
    assert_eq!(child.state, ActivityState::Running);
    assert_eq!(child.started_at_ms, Some(child.updated_at_ms));
    assert!(
        observed
            .iter()
            .any(|a| a.kind == ActivityKind::Task && a.state == ActivityState::Completed)
    );
    assert!(
        observed
            .iter()
            .any(|a| a.kind == ActivityKind::Teammate && a.state == ActivityState::Idle)
    );

    expect_hook_success(invoke_hook(
        &sandbox,
        installed_command("PreToolUse"),
        Some(&session_id),
        json!({
            "hook_event_name": "PreToolUse",
            "session_id": "claude-parent-id",
            "agent_id": "native-child-id"
        }),
    ));
    expect_hook_success(invoke_hook(
        &sandbox,
        installed_command("SubagentStop"),
        Some(&session_id),
        json!({
            "hook_event_name": "SubagentStop",
            "session_id": "claude-parent-id",
            "agent_id": "native-child-id",
            "last_assistant_message": "private last assistant response",
            "agent_transcript_path": "/private/child/transcript"
        }),
    ));
    let updated = read_activity(&paths, &session_id).expect("read stop observation");
    let finished = updated
        .iter()
        .find(|a| a.kind == ActivityKind::Subagent)
        .unwrap();
    assert_eq!(finished.state, ActivityState::Completed);
    assert_eq!(finished.started_at_ms, child.started_at_ms);
    assert_eq!(finished.role.as_deref(), Some("Explore"));
    assert_eq!(finished.model, None);
    assert_eq!(updated.len(), 3);
    assert_eq!(
        find_session_in_ls(&sandbox, "claude-live").unwrap()["status"],
        blocked["status"]
    );
    let listed = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["sessions"].as_array().map(Vec::len), Some(1));

    let snapshot = sandbox
        .root_dir()
        .join("d.sock.activity")
        .join(format!("{session_id}.json"));
    assert_eq!(
        snapshot
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        snapshot.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let contents = fs::read_to_string(snapshot).expect("read private snapshot");
    assert!(!contents.contains("private"));
    assert!(!contents.contains("transcript"));
    assert!(read_activity(&paths, "deadbeef").unwrap().is_empty());

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn hooks_test_command_passes_end_to_end() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");

    // Run `wells hooks test --json` (also exercises daemon autostart).
    let test_out = sandbox
        .command(wells_bin())
        .args(["hooks", "test", "--json"])
        .output()
        .expect("run wells hooks test --json");
    assert!(
        test_out.status.success(),
        "wells hooks test --json failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&test_out.stdout),
        String::from_utf8_lossy(&test_out.stderr)
    );

    // Track the auto-started daemon PID so assert_no_leaks verifies clean shutdown.
    let status_out = sandbox
        .command(wells_bin())
        .args(["server", "status", "--json"])
        .output()
        .expect("check daemon status");
    assert!(status_out.status.success());
    let status_json: Value =
        serde_json::from_slice(&status_out.stdout).expect("valid server status JSON");
    if let Some(pid) = status_json["pid"].as_u64() {
        sandbox.track_pgid(pid as u32);
    }

    let report: Value =
        serde_json::from_slice(&test_out.stdout).expect("valid hooks test JSON output");
    assert_eq!(report["ok"].as_bool(), Some(true), "report={report}");
    assert_eq!(
        report["cleaned_up"].as_bool(),
        Some(true),
        "report={report}"
    );
    assert_eq!(
        report["checks"]["osc7501"]["ok"].as_bool(),
        Some(true),
        "osc7501 check must pass: {report}"
    );
    assert_eq!(
        report["checks"]["detached_hook"]["ok"].as_bool(),
        Some(true),
        "detached_hook check must pass: {report}"
    );

    // Verify no leftover test sessions remain in `wells ls --json`.
    let ls_out = sandbox
        .command(wells_bin())
        .args(["ls", "--json"])
        .output()
        .expect("run wells ls --json");
    assert!(ls_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("valid ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert!(
        sessions.is_empty(),
        "expected zero leftover sessions after hooks test, got: {sessions:?}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

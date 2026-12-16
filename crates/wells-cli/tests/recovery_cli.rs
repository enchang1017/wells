use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use wells_test_harness::{TestSandbox, kill_process_group, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn canonical(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn spawn_bg_preserved(
    sandbox: &mut TestSandbox,
    name: &str,
    cwd: &Path,
    extra_args: &[&str],
    script: &str,
) -> (String, u32) {
    let cwd_str = cwd.to_string_lossy().into_owned();
    let mut args = vec!["run", "--bg", "--name", name, "--cwd", &cwd_str, "--json"];
    args.extend_from_slice(extra_args);
    args.extend_from_slice(&["--", "/bin/sh", "-c", script]);

    let out = sandbox
        .run_wells_ok(wells_bin(), &args)
        .expect("wells run --bg");
    let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    let id = json["session"]["id"].as_str().expect("id").to_owned();
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
    (id, pid)
}

async fn crash_daemon(sandbox: &TestSandbox, daemon_pid: u32) {
    kill_process_group(daemon_pid, Duration::from_millis(0)).expect("kill daemon abruptly");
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
    .expect("crashed daemon must stop answering");
}

fn start_daemon_with_env(sandbox: &mut TestSandbox, extra_env: &[(&str, &str)]) -> u32 {
    let mut cmd = sandbox.command(wells_bin());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd
        .args(["server", "start", "--json"])
        .output()
        .expect("start daemon with env");
    assert!(
        out.status.success(),
        "server start failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
    pid
}

#[tokio::test]
async fn crash_recovery_rebuilds_preserved_session_in_last_cwd_with_osc7_and_osc7577() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let daemon_pid = sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let dir_a = sandbox.root_dir().join("dir_a");
    let dir_b = sandbox.root_dir().join("dir_b");
    let bin_dir = sandbox.root_dir().join("mockbin");
    fs::create_dir_all(&dir_a).expect("dir_a");
    fs::create_dir_all(&dir_b).expect("dir_b");
    fs::create_dir_all(&bin_dir).expect("mockbin");

    // Create a mock `claude` executable so built-in adapter native resume from OSC 7577 is
    // verifiable as an actual running recovered process.
    let marker_file = sandbox.root_dir().join("resumed.txt");
    let mock_claude = bin_dir.join("claude");
    fs::write(
        &mock_claude,
        format!(
            "#!/bin/sh\nprintf 'PWD=%s ARGS=%s\\n' \"$PWD\" \"$*\" > \"{}\"\nsleep 30\n",
            marker_file.display()
        ),
    )
    .expect("write mock claude");
    fs::set_permissions(&mock_claude, fs::Permissions::from_mode(0o755)).expect("chmod");

    let dir_b_canon = canonical(&dir_b);
    let osc_script = format!(
        "printf '\\033]7;file://{dir_b_canon}\\007\\033]7577;cwd={dir_b_canon};agent=claude;session_hash=sess_f39ok99\\033\\\\'; sleep 30"
    );

    let (preserved_id, _p1) = spawn_bg_preserved(
        &mut sandbox,
        "keep-me",
        &dir_a,
        &["--preserve"],
        &osc_script,
    );
    let (_ephemeral_id, _p2) = spawn_bg_preserved(&mut sandbox, "drop-me", &dir_a, &[], "sleep 30");

    // Wait until the daemon's PTY reader has processed OSC 7 / OSC 7577 and persisted last_cwd.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "last_cwd to update via OSC 7/7577",
        || async {
            let out = sandbox
                .run_wells_ok(wells_bin(), &["preserve", "keep-me", "--json"])
                .ok()?;
            let json: Value = serde_json::from_slice(&out.stdout).ok()?;
            (json["preserved"].as_bool() == Some(true)
                && json["last_cwd"].as_str() == Some(dir_b_canon.as_str()))
            .then_some(())
        },
    )
    .await
    .expect("OSC 7/7577 last_cwd persisted");

    // Abruptly crash daemon (SIGKILL).
    crash_daemon(&sandbox, daemon_pid).await;

    // Restart daemon with mockbin on PATH so automatic startup recovery rebuilds `keep-me`.
    let current_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    let augmented_path = format!("{}:{current_path}", bin_dir.display());
    let _new_daemon_pid = start_daemon_with_env(&mut sandbox, &[("PATH", &augmented_path)]);

    // Verify `keep-me` was automatically resurrected and `drop-me` was NOT.
    let ls_out = sandbox
        .run_wells_ok(wells_bin(), &["ls", "--running", "--json"])
        .expect("wells ls after restart");
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    let sessions = ls_json["sessions"].as_array().expect("sessions array");
    assert_eq!(
        sessions.len(),
        1,
        "only explicitly preserved session should be resurrected: {sessions:?}"
    );
    let recovered = &sessions[0];
    assert_eq!(recovered["name"].as_str(), Some("keep-me"));
    assert_ne!(recovered["id"].as_str(), Some(preserved_id.as_str()));
    assert_eq!(
        canonical(Path::new(recovered["cwd"].as_str().expect("cwd"))),
        dir_b_canon
    );
    assert_eq!(
        recovered["command"],
        serde_json::json!(["claude", "--resume", "sess_f39ok99"])
    );

    // Wait for the recovered mock `claude` process to write its observed PWD & args.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "mock claude marker file",
        || async {
            let content = fs::read_to_string(&marker_file).ok()?;
            (!content.is_empty()).then_some(content)
        },
    )
    .await
    .expect("mock claude should have run");
    let observed = fs::read_to_string(&marker_file).expect("read marker");
    assert!(
        observed.contains("ARGS=--resume sess_f39ok99"),
        "expected native resume args, got: {observed}"
    );
    assert!(
        observed.contains(&format!("PWD={dir_b_canon}")),
        "expected last_cwd {dir_b_canon}, got: {observed}"
    );

    // Confirm `wells preserve keep-me --json` records recovery lineage.
    let pres_after = sandbox
        .run_wells_ok(wells_bin(), &["preserve", "keep-me", "--json"])
        .expect("preserve query after recovery");
    let pres_json: Value = serde_json::from_slice(&pres_after.stdout).expect("preserve JSON");
    assert_eq!(pres_json["preserved"].as_bool(), Some(true));
    assert_eq!(
        pres_json["recovered_from_session_id"].as_str(),
        Some(preserved_id.as_str())
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("zero orphan leaks");
}

#[tokio::test]
async fn stale_deleted_last_cwd_falls_back_safely_with_warning() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let daemon_pid = sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let base_dir = sandbox.root_dir().join("base");
    let gone_dir = sandbox.root_dir().join("ephemeral_sub");
    fs::create_dir_all(&base_dir).expect("base_dir");
    fs::create_dir_all(&gone_dir).expect("gone_dir");

    let base_canon = canonical(&base_dir);
    let gone_canon = canonical(&gone_dir);
    let script = format!("printf '\\033]7;file://{gone_canon}\\007'; sleep 30");
    let (_sid, _pid) = spawn_bg_preserved(
        &mut sandbox,
        "stale-dir",
        &base_dir,
        &["--preserve"],
        &script,
    );

    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "last_cwd updated to ephemeral_sub",
        || async {
            let out = sandbox
                .run_wells_ok(wells_bin(), &["preserve", "stale-dir", "--json"])
                .ok()?;
            let json: Value = serde_json::from_slice(&out.stdout).ok()?;
            (json["last_cwd"].as_str() == Some(gone_canon.as_str())).then_some(())
        },
    )
    .await
    .expect("last_cwd recorded");

    crash_daemon(&sandbox, daemon_pid).await;
    fs::remove_dir_all(&gone_dir).expect("delete recorded last_cwd before restart");

    // Start with auto-recovery disabled so we can inspect explicit `wells recover --json` output.
    start_daemon_with_env(&mut sandbox, &[("WELLS_DISABLE_AUTO_RECOVERY", "1")]);

    let rec_out = sandbox
        .run_wells_ok(wells_bin(), &["recover", "--json"])
        .expect("wells recover --json");
    let rec_json: Value = serde_json::from_slice(&rec_out.stdout).expect("recover JSON");
    let recovered = rec_json["recovered"].as_array().expect("recovered array");
    assert_eq!(recovered.len(), 1, "expected 1 recovered: {rec_json}");
    assert_eq!(
        canonical(Path::new(recovered[0]["cwd"].as_str().expect("cwd"))),
        base_canon
    );
    assert_eq!(
        recovered[0]["original_cwd"].as_str(),
        Some(gone_canon.as_str())
    );
    let warnings = rec_json["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .filter_map(Value::as_str)
            .any(|w| w.contains(&gone_canon) && w.contains("falling back")),
        "expected stale-directory fallback warning, got: {warnings:?}"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("zero orphan leaks");
}

#[tokio::test]
async fn manual_kill_prevents_resurrection_after_restart_and_explicit_recover() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let work_dir = sandbox.root_dir().join("wk");
    fs::create_dir_all(&work_dir).expect("work_dir");

    let (killed_id, _pid) = spawn_bg_preserved(
        &mut sandbox,
        "manual-kill-me",
        &work_dir,
        &["--preserve"],
        "sleep 30",
    );

    // Explicitly kill the preserved session.
    sandbox
        .run_wells_ok(wells_bin(), &["kill", "manual-kill-me", "--force"])
        .expect("wells kill");

    // Restart daemon (graceful stop + start).
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("restart daemon");

    // Must NOT be automatically resurrected.
    let ls_out = sandbox
        .run_wells_ok(wells_bin(), &["ls", "--running", "--json"])
        .expect("wells ls");
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    assert_eq!(
        ls_json["sessions"].as_array().expect("sessions").len(),
        0,
        "manually killed session must not resurrect on startup: {ls_json}"
    );

    // Even explicit `wells recover --include-exited` must skip with `manually_terminated`.
    let rec_out = sandbox
        .run_wells_ok(wells_bin(), &["recover", "--include-exited", "--json"])
        .expect("wells recover");
    let rec_json: Value = serde_json::from_slice(&rec_out.stdout).expect("recover JSON");
    assert_eq!(rec_json["recovered"].as_array().unwrap().len(), 0);
    let skipped = rec_json["skipped"].as_array().expect("skipped array");
    assert!(
        skipped.iter().any(|item| {
            item["session_id"].as_str() == Some(killed_id.as_str())
                && item["reason"].as_str() == Some("manually_terminated")
        }),
        "expected manually_terminated skip for {killed_id}, got: {skipped:?}"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("no leaked processes");
}

#[tokio::test]
async fn untrusted_osc7577_and_invalid_resume_command_are_rejected_safely() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let daemon_pid = sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let work_dir = sandbox.root_dir().join("sec");
    fs::create_dir_all(&work_dir).expect("work_dir");
    let pwn_marker = sandbox.root_dir().join("pwned.marker");

    // Session 1: preserved session emitting an untrusted shell-injection OSC 7577 payload.
    let evil_script = format!(
        "printf '\\033]7577;cwd={};cmd=claude --resume abc; touch {}\\007'; sleep 30",
        work_dir.display(),
        pwn_marker.display()
    );
    let (osc_sid, _p1) = spawn_bg_preserved(
        &mut sandbox,
        "untrusted-osc",
        &work_dir,
        &["--preserve"],
        &evil_script,
    );

    // Session 2: preserved session with an explicit user `--resume-cmd` pointing to a missing binary.
    let (bad_cmd_sid, _p2) = spawn_bg_preserved(
        &mut sandbox,
        "bad-explicit",
        &work_dir,
        &[
            "--preserve",
            "--resume-cmd",
            "/nonexistent/wells-missing-tool --flag",
        ],
        "sleep 30",
    );

    // Wait until OSC 7577 hint is processed by PTY reader (confirmed by checking recovery record on disk).
    let rec_path = sandbox
        .state_dir()
        .join("recovery")
        .join(format!("{osc_sid}.json"));
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(30),
        "OSC 7577 hint persisted in recovery record",
        || async {
            let text = fs::read_to_string(&rec_path).ok()?;
            text.contains("osc7577_hint").then_some(())
        },
    )
    .await
    .expect("OSC 7577 hint written");

    crash_daemon(&sandbox, daemon_pid).await;
    start_daemon_with_env(&mut sandbox, &[("WELLS_DISABLE_AUTO_RECOVERY", "1")]);

    let rec_out = sandbox
        .run_wells_ok(wells_bin(), &["recover", "--json"])
        .expect("wells recover --json");
    let rec_json: Value = serde_json::from_slice(&rec_out.stdout).expect("recover JSON");

    // 1. Untrusted OSC 7577 command must NEVER execute malicious payload; must fall back to safe shell with warning.
    assert!(
        !pwn_marker.exists(),
        "malicious OSC 7577 payload must NEVER be executed!"
    );
    let recovered = rec_json["recovered"].as_array().expect("recovered array");
    let osc_recovered = recovered
        .iter()
        .find(|item| item["source_session_id"].as_str() == Some(osc_sid.as_str()))
        .expect("untrusted-osc should fall back safely");
    assert_eq!(osc_recovered["source"].as_str(), Some("shell_fallback"));
    assert!(
        osc_recovered["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .filter_map(Value::as_str)
            .any(|w| w.contains("rejected untrusted OSC 7577")),
        "expected untrusted OSC 7577 rejection warning: {osc_recovered}"
    );

    // 2. Broken explicit `--resume-cmd` must be skipped cleanly with `invalid_command`.
    let skipped = rec_json["skipped"].as_array().expect("skipped array");
    assert!(
        skipped.iter().any(|item| {
            item["session_id"].as_str() == Some(bad_cmd_sid.as_str())
                && item["reason"].as_str() == Some("invalid_command")
        }),
        "expected invalid_command skip for {bad_cmd_sid}, got: {skipped:?}"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox
        .cleanup_processes(Duration::from_millis(500))
        .expect("zero orphan leaks");
}

#[tokio::test]
async fn duplicate_start_protection_blocks_concurrent_and_repeated_recover() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let work_dir = sandbox.root_dir().join("dup");
    fs::create_dir_all(&work_dir).expect("work_dir");

    let (orig_id, _pid) = spawn_bg_preserved(
        &mut sandbox,
        "singleton",
        &work_dir,
        &["--preserve"],
        "sleep 30",
    );

    // Graceful stop marks running preserved session `interrupted_by_daemon = true`.
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    start_daemon_with_env(&mut sandbox, &[("WELLS_DISABLE_AUTO_RECOVERY", "1")]);

    // Invoke `wells recover --json` concurrently from two threads at the exact same time.
    let sock = sandbox.socket_path().to_path_buf();
    let state = sandbox.state_dir().to_path_buf();
    let log = sandbox.log_dir().to_path_buf();

    let run_recover =
        |sock: std::path::PathBuf, state: std::path::PathBuf, log: std::path::PathBuf| {
            std::thread::spawn(move || {
                let out = std::process::Command::new(wells_bin())
                    .env("WELLS_SOCKET", &sock)
                    .env("WELLS_STATE_DIR", &state)
                    .env("WELLS_LOG_DIR", &log)
                    .env("WELLS_DISABLE_NOTIFICATIONS", "1")
                    .args(["recover", "--json"])
                    .output()
                    .expect("spawn wells recover");
                assert!(
                    out.status.success(),
                    "wells recover failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                serde_json::from_slice::<Value>(&out.stdout).expect("recover JSON")
            })
        };

    let t1 = run_recover(sock.clone(), state.clone(), log.clone());
    let t2 = run_recover(sock, state, log);
    let r1 = t1.join().expect("thread 1");
    let r2 = t2.join().expect("thread 2");

    let count1 = r1["recovered"].as_array().unwrap().len();
    let count2 = r2["recovered"].as_array().unwrap().len();
    assert_eq!(
        count1 + count2,
        1,
        "concurrent recover must spawn exactly 1 session total; r1={r1}, r2={r2}"
    );
    let loser = if count1 == 0 { &r1 } else { &r2 };
    assert!(
        loser["skipped"].as_array().unwrap().iter().any(|s| {
            s["session_id"].as_str() == Some(orig_id.as_str())
                && s["reason"].as_str() == Some("already_running")
        }),
        "losing concurrent recover call must report already_running: {loser}"
    );

    // Third sequential call must also spawn 0 and report already_running.
    let r3_out = sandbox
        .run_wells_ok(wells_bin(), &["recover", "--json"])
        .expect("third recover");
    let r3: Value = serde_json::from_slice(&r3_out.stdout).expect("r3 JSON");
    assert_eq!(r3["recovered"].as_array().unwrap().len(), 0);
    assert!(
        r3["skipped"].as_array().unwrap().iter().any(|s| {
            s["session_id"].as_str() == Some(orig_id.as_str())
                && s["reason"].as_str() == Some("already_running")
        }),
        "repeated recover must report already_running: {r3}"
    );

    // Daemon must hold strictly ONE running session.
    let ls_out = sandbox
        .run_wells_ok(wells_bin(), &["ls", "--running", "--json"])
        .expect("wells ls");
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("ls JSON");
    assert_eq!(ls_json["sessions"].as_array().unwrap().len(), 1);

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("no leaked processes");
}

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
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

#[test]
fn skill_cli_print_install_status_and_all_targets_lifecycle() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let custom_dir = sandbox.root_dir().join("custom-skills");
    let custom_dir_str = custom_dir.to_str().expect("utf8 custom_dir");

    // 1. `wells skill print` outputs frontmatter + Team Lead commands.
    let print_out = sandbox
        .command(wells_bin())
        .args(["skill", "print"])
        .output()
        .expect("run wells skill print");
    assert!(
        print_out.status.success(),
        "skill print failed: stderr={}",
        String::from_utf8_lossy(&print_out.stderr)
    );
    let printed = String::from_utf8(print_out.stdout).expect("valid UTF-8 SKILL.md");
    assert!(printed.starts_with("---\n"));
    assert!(printed.contains("name: wells"));
    assert!(printed.contains("wells team spawn"));
    assert!(printed.contains("wells report --state needs_you"));

    // 2. Status before install reports `missing`.
    let status_missing_out = sandbox
        .command(wells_bin())
        .args(["skill", "status", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run wells skill status missing");
    assert!(status_missing_out.status.success());
    let status_missing: Value =
        serde_json::from_slice(&status_missing_out.stdout).expect("valid status JSON");
    assert_eq!(
        status_missing["targets"][0]["status"].as_str(),
        Some("missing")
    );
    assert!(status_missing["targets"][0]["bytes"].is_null());

    // 3. Dry-run install creates nothing on disk.
    let dry_out = sandbox
        .command(wells_bin())
        .args([
            "skill",
            "install",
            "--dir",
            custom_dir_str,
            "--dry-run",
            "--json",
        ])
        .output()
        .expect("run wells skill install --dry-run");
    assert!(dry_out.status.success());
    let dry_json: Value = serde_json::from_slice(&dry_out.stdout).expect("valid dry-run JSON");
    assert_eq!(dry_json["dry_run"].as_bool(), Some(true));
    assert_eq!(dry_json["results"][0]["status"].as_str(), Some("installed"));
    let installed_path = custom_dir.join("wells").join("SKILL.md");
    assert!(!installed_path.exists());

    // 4. Real install writes exact printed SKILL.md bytes.
    let install_out = sandbox
        .command(wells_bin())
        .args(["skill", "install", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run wells skill install");
    assert!(install_out.status.success());
    let install_json: Value =
        serde_json::from_slice(&install_out.stdout).expect("valid install JSON");
    assert_eq!(install_json["dry_run"].as_bool(), Some(false));
    assert_eq!(
        install_json["results"][0]["status"].as_str(),
        Some("installed")
    );
    assert_eq!(
        fs::read_to_string(&installed_path).expect("read installed SKILL.md"),
        printed
    );

    // 5. Idempotent re-install reports `unchanged`.
    let second_out = sandbox
        .command(wells_bin())
        .args(["skill", "install", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run second wells skill install");
    assert!(second_out.status.success());
    let second_json: Value =
        serde_json::from_slice(&second_out.stdout).expect("valid second install JSON");
    assert_eq!(
        second_json["results"][0]["status"].as_str(),
        Some("unchanged")
    );

    // 6. Status now reports `up_to_date`.
    let status_ok_out = sandbox
        .command(wells_bin())
        .args(["skill", "status", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run wells skill status up_to_date");
    assert!(status_ok_out.status.success());
    let status_ok: Value =
        serde_json::from_slice(&status_ok_out.stdout).expect("valid status JSON");
    assert_eq!(
        status_ok["targets"][0]["status"].as_str(),
        Some("up_to_date")
    );
    assert_eq!(
        status_ok["targets"][0]["bytes"].as_u64(),
        Some(printed.len() as u64)
    );

    // 7. Modifying the installed file causes status -> `outdated`, then install -> `updated`.
    fs::write(&installed_path, "# outdated\n").expect("corrupt installed skill");
    let status_stale_out = sandbox
        .command(wells_bin())
        .args(["skill", "status", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run wells skill status outdated");
    assert!(status_stale_out.status.success());
    let status_stale: Value =
        serde_json::from_slice(&status_stale_out.stdout).expect("valid outdated status JSON");
    assert_eq!(
        status_stale["targets"][0]["status"].as_str(),
        Some("outdated")
    );

    let repair_out = sandbox
        .command(wells_bin())
        .args(["skill", "install", "--dir", custom_dir_str, "--json"])
        .output()
        .expect("run repair skill install");
    assert!(repair_out.status.success());
    let repair_json: Value = serde_json::from_slice(&repair_out.stdout).expect("valid repair JSON");
    assert_eq!(
        repair_json["results"][0]["status"].as_str(),
        Some("updated")
    );

    // 8. `--target all` with sandboxed HOME installs all 4 standard agent targets.
    let fake_home = sandbox.root_dir().join("home");
    fs::create_dir_all(&fake_home).expect("create fake home");
    let all_out = sandbox
        .command(wells_bin())
        .env("HOME", &fake_home)
        .args(["skill", "install", "--target", "all", "--json"])
        .output()
        .expect("run wells skill install --target all");
    assert!(all_out.status.success());
    let all_json: Value = serde_json::from_slice(&all_out.stdout).expect("valid all install JSON");
    let results = all_json["results"].as_array().expect("results array");
    assert_eq!(results.len(), 4);
    for rel in [
        ".agents/skills/wells/SKILL.md",
        ".claude/skills/wells/SKILL.md",
        ".codex/skills/wells/SKILL.md",
        ".gemini/antigravity/skills/wells/SKILL.md",
    ] {
        let p = fake_home.join(rel);
        assert!(p.exists(), "expected installed skill at {}", p.display());
    }
}

#[test]
fn hooks_print_and_install_support_all_six_multi_agent_presets() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");

    // 1. Settings-JSON presets: claude, gemini, agy.
    for preset in ["claude", "gemini", "agy"] {
        let print_out = sandbox
            .command(wells_bin())
            .args(["hooks", "print", preset, "--wells-bin", wells_bin()])
            .output()
            .expect("run wells hooks print");
        assert!(
            print_out.status.success(),
            "hooks print {preset} failed: {}",
            String::from_utf8_lossy(&print_out.stderr)
        );
        let cfg: Value = serde_json::from_slice(&print_out.stdout)
            .unwrap_or_else(|e| panic!("hooks print {preset} must output valid JSON: {e}"));
        assert!(
            cfg["hooks"].is_object(),
            "hooks print {preset} must contain hooks object"
        );

        let settings_path = sandbox.root_dir().join(format!("{preset}-settings.json"));
        fs::write(&settings_path, "{\"userKey\": true}\n").expect("seed user settings");
        let path_str = settings_path.to_str().expect("utf8 path");

        let install_out = sandbox
            .command(wells_bin())
            .args([
                "hooks",
                "install",
                preset,
                "--settings-path",
                path_str,
                "--wells-bin",
                wells_bin(),
                "--json",
            ])
            .output()
            .expect("run wells hooks install");
        assert!(
            install_out.status.success(),
            "hooks install {preset} failed: {}",
            String::from_utf8_lossy(&install_out.stderr)
        );
        let install_json: Value =
            serde_json::from_slice(&install_out.stdout).expect("valid install JSON");
        assert_eq!(install_json["agent"].as_str(), Some(preset));
        assert_eq!(install_json["kind"].as_str(), Some("settings_json"));
        assert_eq!(install_json["changed"].as_bool(), Some(true));
        let expected_hooks = if preset == "claude" { 8 } else { 3 };
        assert_eq!(
            install_json["added"].as_array().map(Vec::len),
            Some(expected_hooks)
        );

        let merged: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).expect("read merged"))
                .expect("valid merged JSON");
        assert_eq!(merged["userKey"].as_bool(), Some(true));
    }

    // 2. Wrapper/CLI presets: codex, opencode, cursor.
    for preset in ["codex", "opencode", "cursor"] {
        let print_out = sandbox
            .command(wells_bin())
            .args(["hooks", "print", preset, "--wells-bin", wells_bin()])
            .output()
            .expect("run wells hooks print wrapper");
        assert!(
            print_out.status.success(),
            "hooks print {preset} failed: {}",
            String::from_utf8_lossy(&print_out.stderr)
        );
        let script = String::from_utf8(print_out.stdout).expect("valid UTF-8 script");
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("WELLS_SESSION_ID"));
        assert!(script.contains(&format!("--app {preset}")));

        let script_path = sandbox.root_dir().join(format!("{preset}-hook.sh"));
        let path_str = script_path.to_str().expect("utf8 script path");

        let install_out = sandbox
            .command(wells_bin())
            .args([
                "hooks",
                "install",
                preset,
                "--settings-path",
                path_str,
                "--wells-bin",
                wells_bin(),
                "--json",
            ])
            .output()
            .expect("run wells hooks install wrapper");
        assert!(
            install_out.status.success(),
            "hooks install {preset} failed: {}",
            String::from_utf8_lossy(&install_out.stderr)
        );
        let install_json: Value =
            serde_json::from_slice(&install_out.stdout).expect("valid wrapper install JSON");
        assert_eq!(install_json["agent"].as_str(), Some(preset));
        assert_eq!(install_json["kind"].as_str(), Some("wrapper_script"));
        assert_eq!(install_json["changed"].as_bool(), Some(true));
        assert!(script_path.exists());

        #[cfg(unix)]
        {
            let mode = fs::metadata(&script_path)
                .expect("script metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "{preset} wrapper must be executable");
        }
    }
}

#[tokio::test]
async fn hooks_ingest_extracts_session_hash_from_claude_stdin_and_codex_notify_arg() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    // Spawn a live managed session.
    let run_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "ingest-target",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "sleep 30",
        ])
        .output()
        .expect("spawn ingest-target session");
    assert!(
        run_out.status.success(),
        "wells run failed: {}",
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

    // 1. Install Claude hooks and execute the generated Notification command with Claude JSON on stdin.
    let claude_settings = sandbox.root_dir().join("claude-settings.json");
    let install_claude = sandbox
        .command(wells_bin())
        .args([
            "hooks",
            "install",
            "claude",
            "--settings-path",
            claude_settings.to_str().expect("utf8 path"),
            "--wells-bin",
            wells_bin(),
        ])
        .output()
        .expect("install claude hooks");
    assert!(install_claude.status.success());

    let parsed_claude: Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).expect("read claude settings"))
            .expect("valid JSON");
    let notif_cmd = parsed_claude["hooks"]["Notification"][0]["hooks"][0]["command"]
        .as_str()
        .expect("claude Notification command");

    let mut child = sandbox
        .command("/bin/sh")
        .env("WELLS_SESSION_ID", &session_id)
        .args(["-c", notif_cmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn claude notification hook");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin
            .write_all(
                br#"{"session_id":"claude-sess-xyz-999","hook_event_name":"Notification","message":"Approve deploy?"}"#,
            )
            .expect("write hook stdin JSON");
    }
    let output = child.wait_with_output().expect("wait claude hook");
    assert!(
        output.status.success(),
        "claude hook failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let after_claude = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "session to record blocked state and claude session hash",
        || {
            let matched = find_session_in_ls(&sandbox, "ingest-target").filter(|s| {
                s["status"]["state"].as_str() == Some("blocked")
                    && s["meta"]["agent_session_hash"].as_str() == Some("claude-sess-xyz-999")
            });
            std::future::ready(matched)
        },
    )
    .await
    .expect("session should update state and agent_session_hash from Claude hook stdin");

    assert_eq!(after_claude["status"]["app"].as_str(), Some("claude"));
    assert_eq!(
        after_claude["status"]["message"].as_str(),
        Some("Approve deploy?")
    );
    assert_eq!(
        after_claude["meta"]["agent_session_hash"].as_str(),
        Some("claude-sess-xyz-999")
    );

    // 2. Install Codex notify adapter and invoke it with Codex's `$1` JSON payload.
    let codex_script = sandbox.root_dir().join("codex-notify.sh");
    let install_codex = sandbox
        .command(wells_bin())
        .args([
            "hooks",
            "install",
            "codex",
            "--settings-path",
            codex_script.to_str().expect("utf8 path"),
            "--wells-bin",
            wells_bin(),
        ])
        .output()
        .expect("install codex notify script");
    assert!(install_codex.status.success());

    let codex_out = sandbox
        .command(&codex_script)
        .env("WELLS_SESSION_ID", &session_id)
        .arg(r#"{"type":"agent-turn-complete","thread-id":"codex-thr-555","last-assistant-message":"Done refactoring"}"#)
        .output()
        .expect("run codex notify script");
    assert!(
        codex_out.status.success(),
        "codex notify script failed: {}",
        String::from_utf8_lossy(&codex_out.stderr)
    );

    let after_codex = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "session to record done state and codex thread-id hash",
        || {
            let matched = find_session_in_ls(&sandbox, "ingest-target").filter(|s| {
                s["status"]["state"].as_str() == Some("done")
                    && s["meta"]["agent_session_hash"].as_str() == Some("codex-thr-555")
            });
            std::future::ready(matched)
        },
    )
    .await
    .expect("session should update state and agent_session_hash from Codex notify script");

    assert_eq!(after_codex["status"]["app"].as_str(), Some("codex"));
    assert_eq!(
        after_codex["status"]["message"].as_str(),
        Some("Done refactoring")
    );
    assert_eq!(
        after_codex["meta"]["agent_session_hash"].as_str(),
        Some("codex-thr-555")
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

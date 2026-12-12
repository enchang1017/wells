use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::ENV_WELLS_AGENTS_CONFIG;
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn write_executable_script(path: &std::path::Path, body: &str) {
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[tokio::test]
async fn auto_detect_agent_parent_inheritance_env_injection_and_ls_table() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let lead_env_file = sandbox.root_dir().join("lead_env.txt");
    let worker_env_file = sandbox.root_dir().join("worker_env.txt");

    // Executable named `claude` to exercise binary-basename auto-detection without `--agent`.
    let fake_claude = sandbox.bin_dir().join("claude");
    write_executable_script(
        &fake_claude,
        &format!(
            "#!/bin/sh\nenv > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\nsleep 30\n",
            lead_env_file.display()
        ),
    );

    // 1. Spawn Lead session without `--agent` -> auto-detects `claude`.
    let lead_out = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "lead-1",
            "--team",
            "core",
            "--role",
            "lead",
            "--task",
            "Lead sprint",
            "--json",
            "--",
            fake_claude.to_str().expect("utf8 path"),
        ])
        .output()
        .expect("spawn lead session");
    assert!(
        lead_out.status.success(),
        "lead spawn failed: stderr={}",
        String::from_utf8_lossy(&lead_out.stderr)
    );
    let lead_json: Value = serde_json::from_slice(&lead_out.stdout).expect("lead JSON");
    let lead_id = lead_json["session"]["id"]
        .as_str()
        .expect("lead id")
        .to_owned();
    let lead_pid = lead_json["session"]["process"]["pid"]
        .as_u64()
        .expect("lead pid") as u32;
    sandbox.track_pgid(lead_pid);

    assert_eq!(
        lead_json["session"]["meta"]["agent_kind"].as_str(),
        Some("claude")
    );
    assert_eq!(lead_json["session"]["meta"]["role"].as_str(), Some("lead"));
    assert_eq!(
        lead_json["session"]["meta"]["team_name"].as_str(),
        Some("core")
    );
    assert_eq!(
        lead_json["session"]["meta"]["team_id"].as_str(),
        Some("core")
    );
    assert_eq!(
        lead_json["session"]["meta"]["task_summary"].as_str(),
        Some("Lead sprint")
    );
    assert!(
        lead_json["session"]["meta"]
            .get("parent_session_id")
            .is_none()
    );

    let lead_env = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "lead env dump",
        || std::future::ready(fs::read_to_string(&lead_env_file).ok()),
    )
    .await
    .expect("lead env written");
    assert!(
        lead_env.lines().any(|l| l == "WELLS_AGENT_KIND=claude"),
        "{lead_env}"
    );
    assert!(
        lead_env.lines().any(|l| l == "WELLS_TEAM_ROLE=lead"),
        "{lead_env}"
    );
    assert!(
        lead_env.lines().any(|l| l == "WELLS_TEAM_ID=core"),
        "{lead_env}"
    );
    assert!(
        !lead_env
            .lines()
            .any(|l| l.starts_with("WELLS_PARENT_SESSION_ID=")),
        "{lead_env}"
    );

    // 2. Spawn Worker session with `WELLS_SESSION_ID=<lead_id>` in caller env -> auto-inherits parent.
    let worker_out = sandbox
        .command(wells_bin())
        .env("WELLS_SESSION_ID", &lead_id)
        .args([
            "run",
            "--bg",
            "--name",
            "worker-codex",
            "--agent",
            "codex",
            "--team",
            "core",
            "--role",
            "worker",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            &format!(
                "env > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"; sleep 30",
                worker_env_file.display()
            ),
        ])
        .output()
        .expect("spawn worker session");
    assert!(
        worker_out.status.success(),
        "worker spawn failed: stderr={}",
        String::from_utf8_lossy(&worker_out.stderr)
    );
    let worker_json: Value = serde_json::from_slice(&worker_out.stdout).expect("worker JSON");
    let worker_pid = worker_json["session"]["process"]["pid"]
        .as_u64()
        .expect("worker pid") as u32;
    sandbox.track_pgid(worker_pid);

    assert_eq!(
        worker_json["session"]["meta"]["agent_kind"].as_str(),
        Some("codex")
    );
    assert_eq!(
        worker_json["session"]["meta"]["role"].as_str(),
        Some("worker")
    );
    assert_eq!(
        worker_json["session"]["meta"]["parent_session_id"].as_str(),
        Some(lead_id.as_str())
    );

    let worker_env = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "worker env dump",
        || std::future::ready(fs::read_to_string(&worker_env_file).ok()),
    )
    .await
    .expect("worker env written");
    assert!(
        worker_env.lines().any(|l| l == "WELLS_AGENT_KIND=codex"),
        "{worker_env}"
    );
    assert!(
        worker_env.lines().any(|l| l == "WELLS_TEAM_ROLE=worker"),
        "{worker_env}"
    );
    assert!(
        worker_env.lines().any(|l| l == "WELLS_TEAM_ID=core"),
        "{worker_env}"
    );
    assert!(
        worker_env
            .lines()
            .any(|l| l == format!("WELLS_PARENT_SESSION_ID={lead_id}")),
        "{worker_env}"
    );

    // 3. `--no-parent` suppresses WELLS_SESSION_ID inheritance.
    let detached_out = sandbox
        .command(wells_bin())
        .env("WELLS_SESSION_ID", &lead_id)
        .args([
            "run",
            "--bg",
            "--name",
            "solo-shell",
            "--no-parent",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "sleep 30",
        ])
        .output()
        .expect("spawn solo session");
    assert!(detached_out.status.success());
    let detached_json: Value = serde_json::from_slice(&detached_out.stdout).expect("solo JSON");
    sandbox.track_pgid(detached_json["session"]["process"]["pid"].as_u64().unwrap() as u32);
    assert_eq!(
        detached_json["session"]["meta"]["agent_kind"].as_str(),
        Some("shell")
    );
    assert!(
        detached_json["session"]["meta"]
            .get("parent_session_id")
            .is_none()
    );

    // 4. `wells ls` human table renders AGENT badges and ROLE/TEAM column cleanly.
    let ls_out = sandbox
        .run_wells_ok(wells_bin(), &["ls"])
        .expect("wells ls");
    let ls_text = String::from_utf8_lossy(&ls_out.stdout);
    assert!(ls_text.contains("AGENT"), "{ls_text}");
    assert!(ls_text.contains("ROLE"), "{ls_text}");
    assert!(ls_text.contains("✦ claude"), "{ls_text}");
    assert!(ls_text.contains("LEAD:core"), "{ls_text}");
    assert!(ls_text.contains("⌘ codex"), "{ls_text}");
    assert!(ls_text.contains("WORKER:core"), "{ls_text}");
    assert!(ls_text.contains("$ shell"), "{ls_text}");

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn foreground_agent_is_detected_in_managed_pty_and_clears_on_shell_return() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let fake_claude = sandbox.bin_dir().join("claude");
    fs::copy(wells_bin(), &fake_claude).expect("copy wells CLI as a harmless long-running agent");
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).expect("chmod fake agent");
    let spawned = sandbox
        .command(wells_bin())
        .args([
            "run",
            "--bg",
            "--name",
            "foreground-check",
            "--json",
            "--",
            "/bin/zsh",
            "-f",
            "-i",
        ])
        .output()
        .expect("spawn shell PTY");
    assert!(
        spawned.status.success(),
        "{}",
        String::from_utf8_lossy(&spawned.stderr)
    );
    let json: Value = serde_json::from_slice(&spawned.stdout).expect("spawn JSON");
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
    let id = json["session"]["id"].as_str().unwrap().to_owned();

    let prompt = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(30),
        "interactive zsh prompt",
        || async {
            let out = sandbox
                .command(wells_bin())
                .args(["read", &id, "--json"])
                .output()
                .ok()?;
            let value: Value = serde_json::from_slice(&out.stdout).ok()?;
            let content = value["content"].as_str()?;
            content.contains('%').then_some(content.to_owned())
        },
    )
    .await
    .expect("zsh prompt emitted");
    assert!(prompt.contains('%'));

    let mut client = wells_core::DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("RPC client");
    client
        .session_send(&wells_protocol::SessionSendParams {
            target: id.clone(),
            text: Some(format!("{} events", fake_claude.display())),
            no_enter: true,
            keys: vec!["enter".into()],
        })
        .await
        .expect("launch foreground event stream in shell");
    let running_result = wait_until(
        Duration::from_secs(4),
        Duration::from_millis(30),
        "foreground event-stream agent",
        || async {
            let out = sandbox
                .command(wells_bin())
                .args(["ls", "--json"])
                .output()
                .ok()?;
            let value: Value = serde_json::from_slice(&out.stdout).ok()?;
            let session = value["sessions"]
                .as_array()?
                .iter()
                .find(|s| s["id"] == id)?;
            (session["meta"]["foreground_agent"] == "claude").then_some(session.clone())
        },
    )
    .await;
    let running = running_result.expect("foreground group should resolve Claude");
    assert_eq!(running["command"][0], "/bin/zsh");
    assert_eq!(running["meta"]["agent_kind"], "shell");
    client
        .session_send(&wells_protocol::SessionSendParams {
            target: id.clone(),
            text: None,
            no_enter: false,
            keys: vec!["ctrl-c".into()],
        })
        .await
        .expect("stop foreground event stream");
    let returned = wait_until(
        Duration::from_secs(4),
        Duration::from_millis(30),
        "return to shell",
        || async {
            let out = sandbox
                .command(wells_bin())
                .args(["ls", "--json"])
                .output()
                .ok()?;
            let value: Value = serde_json::from_slice(&out.stdout).ok()?;
            let session = value["sessions"]
                .as_array()?
                .iter()
                .find(|s| s["id"] == id)?;
            session["meta"]
                .get("foreground_agent")
                .is_none()
                .then_some(session.clone())
        },
    )
    .await
    .expect("foreground identity clears on shell return");
    assert_eq!(returned["command"][0], "/bin/zsh");
    assert_eq!(returned["meta"]["agent_kind"], "shell");
}

#[tokio::test]
async fn report_bind_hash_osc_and_stdout_auto_capture_persist_across_daemon_stop() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    // A. Stdout auto-capture: mock codex prints native resume hint.
    let codex_hash = "0194f1a2-7b3c-7def-8000-123456789abc";
    let auto_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "auto-codex",
                "--agent",
                "codex",
                "--json",
                "--",
                "/bin/sh",
                "-c",
                &format!("echo 'Resume with: codex resume {codex_hash}'; sleep 30"),
            ],
        )
        .expect("spawn auto-codex");
    let auto_json: Value = serde_json::from_slice(&auto_out.stdout).expect("auto JSON");
    sandbox.track_pgid(auto_json["session"]["process"]["pid"].as_u64().unwrap() as u32);

    // Wait deterministically until daemon persists the auto-captured session hash.
    let auto_record = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(25),
        "auto-captured codex session hash persisted",
        || {
            let out = sandbox
                .run_wells(wells_bin(), &["logs", "auto-codex", "--json"])
                .ok();
            let matched = out.and_then(|o| {
                if !o.status.success() {
                    return None;
                }
                let val: Value = serde_json::from_slice(&o.stdout).ok()?;
                (val["meta"]["agent_session_hash"].as_str() == Some(codex_hash)).then_some(val)
            });
            std::future::ready(matched)
        },
    )
    .await
    .expect("stdout session hash auto-captured");
    assert_eq!(
        auto_record["last_resume_command"],
        json!(["codex", "resume", codex_hash])
    );

    // B. `wells report --session-hash --task` followed by `wells session bind-hash`.
    let report_spawn = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "report-claude",
                "--agent",
                "claude",
                "--team",
                "platform",
                "--role",
                "worker",
                "--json",
                "--",
                "/bin/sh",
                "-c",
                "sleep 30",
            ],
        )
        .expect("spawn report-claude");
    let report_spawn_json: Value =
        serde_json::from_slice(&report_spawn.stdout).expect("spawn json");
    sandbox.track_pgid(
        report_spawn_json["session"]["process"]["pid"]
            .as_u64()
            .unwrap() as u32,
    );

    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "report-claude",
                "--state",
                "working",
                "--app",
                "claude",
                "--session-hash",
                "sess_report_01",
                "--task",
                "Write tests",
                "--json",
            ],
        )
        .expect("wells report with session-hash");

    let after_report = sandbox
        .run_wells_ok(wells_bin(), &["logs", "report-claude", "--json"])
        .expect("logs after report");
    let after_report_json: Value = serde_json::from_slice(&after_report.stdout).expect("logs JSON");
    assert_eq!(
        after_report_json["meta"]["agent_session_hash"].as_str(),
        Some("sess_report_01")
    );
    assert_eq!(
        after_report_json["meta"]["task_summary"].as_str(),
        Some("Write tests")
    );
    assert_eq!(
        after_report_json["last_resume_command"],
        json!(["claude", "--resume", "sess_report_01"])
    );

    // Rebind via `wells session bind-hash` (`session.update_meta` RPC).
    let bind_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "session",
                "bind-hash",
                "report-claude",
                "sess_bound_99",
                "--json",
            ],
        )
        .expect("wells session bind-hash");
    let bind_json: Value = serde_json::from_slice(&bind_out.stdout).expect("bind JSON");
    assert_eq!(
        bind_json["session"]["meta"]["agent_session_hash"].as_str(),
        Some("sess_bound_99")
    );

    // C. OSC 7501 `session_hash=` and `task=` emitted from PTY stream.
    let osc_spawn = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "osc-agy",
                "--agent",
                "agy",
                "--json",
                "--",
                "/bin/sh",
                "-c",
                r#"printf '\033]7501;state=working:app=agy:session_hash=agy_osc_7788:task=Refactor IPC\033\\'; printf 'done\n'"#,
            ],
        )
        .expect("spawn osc-agy");
    let osc_json: Value = serde_json::from_slice(&osc_spawn.stdout).expect("osc spawn JSON");
    sandbox.track_pgid(osc_json["session"]["process"]["pid"].as_u64().unwrap() as u32);
    sandbox
        .run_wells_ok(
            wells_bin(),
            &["wait", "osc-agy", "--state", "exited", "--timeout", "5"],
        )
        .expect("wait osc-agy exited");

    // Stop daemon and verify all persisted v2 records survive offline!
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    assert!(!sandbox.socket_path().exists());

    for (name, expected_kind, expected_hash, expected_resume) in [
        (
            "auto-codex",
            "codex",
            codex_hash,
            json!(["codex", "resume", codex_hash]),
        ),
        (
            "report-claude",
            "claude",
            "sess_bound_99",
            json!(["claude", "--resume", "sess_bound_99"]),
        ),
        (
            "osc-agy",
            "agy",
            "agy_osc_7788",
            json!(["agy", "--resume", "agy_osc_7788"]),
        ),
    ] {
        let out = sandbox
            .run_wells_ok(wells_bin(), &["logs", name, "--json"])
            .expect("wells logs --json offline");
        let rec: Value = serde_json::from_slice(&out.stdout).expect("record JSON");
        assert_eq!(rec["schema_version"].as_u64(), Some(2), "name={name}");
        assert_eq!(
            rec["meta"]["agent_kind"].as_str(),
            Some(expected_kind),
            "name={name}"
        );
        assert_eq!(
            rec["meta"]["agent_session_hash"].as_str(),
            Some(expected_hash),
            "name={name}"
        );
        assert_eq!(rec["last_resume_command"], expected_resume, "name={name}");
    }

    // Verify human `wells logs` renders identity, team, hash, and resume command.
    let human_logs = sandbox
        .run_wells_ok(wells_bin(), &["logs", "report-claude"])
        .expect("human logs offline");
    let human_text = String::from_utf8_lossy(&human_logs.stdout);
    assert!(
        human_text.contains("Agent:    ✦ Claude Code (claude)\n"),
        "{human_text}"
    );
    assert!(
        human_text.contains("Team:     WORKER · platform\n"),
        "{human_text}"
    );
    assert!(
        human_text.contains("Task:     Write tests\n"),
        "{human_text}"
    );
    assert!(
        human_text.contains("Hash:     sess_bound_99\n"),
        "{human_text}"
    );
    assert!(
        human_text.contains("Resume:   claude --resume sess_bound_99\n"),
        "{human_text}"
    );
    assert!(
        !sandbox.socket_path().exists(),
        "wells logs must never autostart the daemon"
    );

    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[test]
fn agents_ls_lists_builtins_custom_overrides_and_schema_includes_update_meta() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");

    // 1. Built-ins via `wells agents ls --json` (no daemon required).
    let out = sandbox
        .command(wells_bin())
        .env(
            ENV_WELLS_AGENTS_CONFIG,
            sandbox.root_dir().join("missing-agents.json"),
        )
        .args(["agents", "ls", "--json"])
        .output()
        .expect("wells agents ls --json");
    assert!(
        out.status.success(),
        "agents ls failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("agents JSON");
    let adapters = doc["adapters"].as_array().expect("adapters array");
    assert_eq!(adapters.len(), 8);
    let kinds: Vec<&str> = adapters
        .iter()
        .map(|a| a["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "agy", "claude", "codex", "grok", "gemini", "cursor", "opencode", "shell"
        ]
    );
    assert!(
        !sandbox.socket_path().exists(),
        "wells agents ls must not start the daemon"
    );

    // 2. Custom `agents.json` override via WELLS_AGENTS_CONFIG.
    let cfg_path = sandbox.root_dir().join("agents.json");
    let custom_cfg = json!({
        "adapters": [
            {
                "kind": "claude",
                "resume_args": ["--resume-custom", "{hash}"]
            },
            {
                "kind": "aider",
                "display_name": "Aider",
                "cli_binary": "aider",
                "icon_glyph": "⚡",
                "icon_key": "aider",
                "accent_hex": "#F59E0B",
                "resume_args": ["--restore", "{hash}"]
            }
        ]
    });
    fs::write(
        &cfg_path,
        serde_json::to_string_pretty(&custom_cfg).unwrap(),
    )
    .expect("write cfg");

    let custom_json_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_AGENTS_CONFIG, &cfg_path)
        .args(["agents", "ls", "--json"])
        .output()
        .expect("wells agents ls --json with custom cfg");
    assert!(custom_json_out.status.success());
    let custom_doc: Value = serde_json::from_slice(&custom_json_out.stdout).expect("custom JSON");
    let custom_adapters = custom_doc["adapters"].as_array().expect("adapters array");
    assert_eq!(custom_adapters.len(), 9);
    let claude = custom_adapters
        .iter()
        .find(|a| a["kind"].as_str() == Some("claude"))
        .expect("claude adapter");
    assert_eq!(claude["resume_args"], json!(["--resume-custom", "{hash}"]));

    let human_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_AGENTS_CONFIG, &cfg_path)
        .args(["agents", "ls"])
        .output()
        .expect("wells agents ls human");
    assert!(human_out.status.success());
    let table = String::from_utf8_lossy(&human_out.stdout);
    assert!(table.contains("KIND"), "{table}");
    assert!(table.contains("RESUME TEMPLATE"), "{table}");
    assert!(table.contains("claude --resume-custom {hash}"), "{table}");
    assert!(table.contains("aider --restore {hash}"), "{table}");

    // 3. OpenRPC schema includes `session.update_meta` and new domain DTOs.
    let schema_out = sandbox
        .command(wells_bin())
        .arg("schema")
        .output()
        .expect("wells schema");
    assert!(schema_out.status.success());
    let schema: Value = serde_json::from_slice(&schema_out.stdout).expect("schema JSON");
    let methods = schema["methods"].as_array().expect("methods array");
    assert!(
        methods
            .iter()
            .any(|m| m["name"].as_str() == Some("session.update_meta")),
        "schema must include session.update_meta"
    );
    assert!(schema["components"]["schemas"].get("AgentKind").is_some());
    assert!(schema["components"]["schemas"].get("TeamRole").is_some());
    assert!(schema["components"]["schemas"].get("SessionMeta").is_some());
}

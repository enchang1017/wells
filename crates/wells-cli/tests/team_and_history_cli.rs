use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::{ENV_WELLS_AGENTS_CONFIG, ENV_WELLS_TEAMS_CONFIG_DIR, TeamMessageKind, TeamStore};
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn write_executable_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

fn run_wells_with_env(
    sandbox: &TestSandbox,
    extra_env: &[(&str, &str)],
    args: &[&str],
) -> std::process::Output {
    let mut cmd = sandbox.command(wells_bin());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.args(args).output().expect("run wells")
}

fn run_wells_ok_json(sandbox: &TestSandbox, extra_env: &[(&str, &str)], args: &[&str]) -> Value {
    let out = run_wells_with_env(sandbox, extra_env, args);
    assert!(
        out.status.success(),
        "wells {:?} failed (status {:?})\nstdout: {}\nstderr: {}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "wells {:?} produced invalid JSON ({err}):\n{}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

async fn wait_for_read_contains(sandbox: &TestSandbox, target: &str, needle: &str) -> String {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(25),
        &format!("session {target} output contains {needle:?}"),
        || {
            let out = sandbox.run_wells(wells_bin(), &["read", target]).ok();
            let matched = out.and_then(|o| {
                if !o.status.success() {
                    return None;
                }
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.contains(needle).then_some(text)
            });
            std::future::ready(matched)
        },
    )
    .await
    .unwrap_or_else(|err| panic!("timed out waiting for {target} to contain {needle:?}: {err}"))
}

#[tokio::test]
async fn cross_agent_team_lifecycle_messaging_handoff_history_resume_and_revive() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");

    // Interactive stub agent script: echoes its argv on boot, echoes every received line,
    // and exits cleanly with code 0 when sent "EXIT_NOW".
    let stub_script = r#"#!/bin/sh
printf 'ARGV:%s\n' "$*"
while IFS= read -r line; do
    clean=$(printf '%s' "$line" | tr -d '\r')
    if [ "$clean" = "EXIT_NOW" ]; then
        printf 'BYE\n'
        exit 0
    fi
    printf 'RECV:%s\n' "$clean"
done
"#;

    let stub_agy = sandbox.bin_dir().join("stub-agy");
    let stub_claude = sandbox.bin_dir().join("stub-claude");
    let stub_codex = sandbox.bin_dir().join("stub-codex");
    for path in [&stub_agy, &stub_claude, &stub_codex] {
        write_executable_script(path, stub_script);
    }

    // Override `cli_binary` for agy, claude, codex while keeping built-in native `resume_args`
    // (`--resume {hash}` for agy/claude and `resume {hash}` for codex).
    let agents_cfg_path = sandbox.root_dir().join("agents.json");
    let agents_cfg = json!({
        "adapters": [
            { "kind": "agy", "cli_binary": stub_agy.to_str().unwrap() },
            { "kind": "claude", "cli_binary": stub_claude.to_str().unwrap() },
            { "kind": "codex", "cli_binary": stub_codex.to_str().unwrap() }
        ]
    });
    fs::write(
        &agents_cfg_path,
        serde_json::to_string_pretty(&agents_cfg).unwrap(),
    )
    .expect("write agents.json");
    let cfg_str = agents_cfg_path.to_string_lossy().into_owned();
    let extra_env = [(ENV_WELLS_AGENTS_CONFIG, cfg_str.as_str())];

    // Start daemon with WELLS_AGENTS_CONFIG in environment.
    let start_out = run_wells_with_env(&sandbox, &extra_env, &["server", "start", "--json"]);
    assert!(
        start_out.status.success(),
        "daemon start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let start_json: Value = serde_json::from_slice(&start_out.stdout).expect("start json");
    sandbox.track_pgid(start_json["pid"].as_u64().unwrap() as u32);

    // 1. Spawn initial Lead session and bind via `wells team create --lead`.
    let lead_spawn = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "run",
            "--bg",
            "--name",
            "lead-agy",
            "--agent",
            "agy",
            "--json",
            "--",
            stub_agy.to_str().unwrap(),
        ],
    );
    let lead_id = lead_spawn["session"]["id"].as_str().unwrap().to_owned();
    sandbox.track_pgid(lead_spawn["session"]["process"]["pid"].as_u64().unwrap() as u32);

    let team_dir = sandbox.root_dir().join("work");
    fs::create_dir_all(&team_dir).expect("create team work dir");
    let created = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "create",
            "alpha",
            "--lead",
            "lead-agy",
            "--cwd",
            team_dir.to_str().unwrap(),
            "--notes",
            "Cross-agent sprint",
            "--json",
        ],
    );
    let team_id = created["team"]["team_id"].as_str().unwrap().to_owned();
    assert_eq!(created["team"]["name"].as_str(), Some("alpha"));
    assert_eq!(
        created["team"]["lead_session_id"].as_str(),
        Some(lead_id.as_str())
    );
    assert_eq!(
        created["lead_session"]["meta"]["role"].as_str(),
        Some("lead")
    );
    assert_eq!(
        created["lead_session"]["meta"]["team_id"].as_str(),
        Some(team_id.as_str())
    );

    // 2. Spawn Claude and Codex workers via `wells team spawn` WITHOUT explicit `-- <cmd...>`,
    //    verifying it resolves `cli_binary` from `AgentRegistry`.
    let claude_spawn = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "spawn",
            "alpha",
            "--agent",
            "claude",
            "--name",
            "dev-claude",
            "--task",
            "Build API",
            "--json",
        ],
    );
    let claude_id = claude_spawn["session"]["id"].as_str().unwrap().to_owned();
    sandbox.track_pgid(claude_spawn["session"]["process"]["pid"].as_u64().unwrap() as u32);
    assert_eq!(
        claude_spawn["session"]["meta"]["parent_session_id"].as_str(),
        Some(lead_id.as_str())
    );
    assert_eq!(
        claude_spawn["session"]["meta"]["role"].as_str(),
        Some("worker")
    );

    let codex_spawn = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "spawn",
            "alpha",
            "--agent",
            "codex",
            "--name",
            "qa-codex",
            "--task",
            "Write tests",
            "--json",
        ],
    );
    let codex_id = codex_spawn["session"]["id"].as_str().unwrap().to_owned();
    sandbox.track_pgid(codex_spawn["session"]["process"]["pid"].as_u64().unwrap() as u32);

    // Wait until all 3 stubs have printed their startup banner so stdin loops are active.
    for target in ["lead-agy", "dev-claude", "qa-codex"] {
        wait_for_read_contains(&sandbox, target, "ARGV:").await;
    }

    // 3. `wells team ls --json` and `wells team status alpha [--json]`.
    let ls_json = run_wells_ok_json(&sandbox, &extra_env, &["team", "ls", "--json"]);
    assert_eq!(ls_json["teams"].as_array().unwrap().len(), 1);
    assert_eq!(ls_json["teams"][0]["running_count"].as_u64(), Some(3));

    let status_json =
        run_wells_ok_json(&sandbox, &extra_env, &["team", "status", "alpha", "--json"]);
    assert_eq!(status_json["running_count"].as_u64(), Some(3));
    assert_eq!(status_json["total_count"].as_u64(), Some(3));
    assert_eq!(
        status_json["lead"]["session_id"].as_str(),
        Some(lead_id.as_str())
    );
    assert_eq!(status_json["workers"].as_array().unwrap().len(), 2);

    let status_human = run_wells_with_env(&sandbox, &extra_env, &["team", "status", "alpha"]);
    assert!(status_human.status.success());
    let tree_text = String::from_utf8_lossy(&status_human.stdout);
    assert!(tree_text.contains("👑 LEAD"), "{tree_text}");
    assert!(tree_text.contains("dev-claude"), "{tree_text}");
    assert!(tree_text.contains("qa-codex"), "{tree_text}");

    // 4. `wells team msg` -> delivered to dev-claude.
    let msg_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "msg",
            "alpha",
            "dev-claude",
            "Implement endpoint",
            "--from",
            "lead-agy",
            "--json",
        ],
    );
    assert_eq!(msg_json["to"].as_str(), Some("dev-claude"));
    wait_for_read_contains(
        &sandbox,
        "dev-claude",
        r#"team="alpha" reply="wells send t1 \"...\"">Implement endpoint</wells>"#,
    )
    .await;

    // 5. `wells team broadcast` -> delivered to dev-claude & qa-codex (excluding sender lead-agy).
    let bcast_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "broadcast",
            "alpha",
            "Freeze branch",
            "--from",
            "lead-agy",
            "--json",
        ],
    );
    assert_eq!(bcast_json["delivered"].as_array().unwrap().len(), 2);
    wait_for_read_contains(
        &sandbox,
        "qa-codex",
        r#"to="all" team="alpha" reply="wells send t1 \"...\"">Freeze branch</wells>"#,
    )
    .await;

    // 6. `wells team handoff` -> captures dev-claude screen output and sends to qa-codex.
    let handoff_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "handoff",
            "alpha",
            "--from",
            "dev-claude",
            "--to",
            "qa-codex",
            "--note",
            "Ready for review",
            "--lines",
            "20",
            "--json",
        ],
    );
    assert!(
        handoff_json["payload"]
            .as_str()
            .unwrap()
            .contains("Implement endpoint")
    );
    wait_for_read_contains(&sandbox, "qa-codex", "Note: Ready for review").await;
    wait_for_read_contains(&sandbox, "qa-codex", "[END WELLS HANDOFF]").await;

    // Verify mailbox JSONL recorded msg, broadcast, and handoff.
    let store = TeamStore::open_at(sandbox.state_dir()).expect("open TeamStore");
    let mailbox = store.read_messages(&team_id).expect("read mailbox");
    assert_eq!(mailbox.len(), 3);
    assert_eq!(mailbox[0].kind, TeamMessageKind::Msg);
    assert_eq!(mailbox[1].kind, TeamMessageKind::Broadcast);
    assert_eq!(mailbox[1].to, None);
    assert_eq!(mailbox[2].kind, TeamMessageKind::Handoff);

    // 7. `wells team promote` -> promote dev-claude to Team Lead.
    let promote_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &["team", "promote", "alpha", "dev-claude", "--json"],
    );
    assert_eq!(promote_json["new_lead"].as_str(), Some(claude_id.as_str()));
    assert_eq!(
        promote_json["previous_lead"].as_str(),
        Some(lead_id.as_str())
    );
    assert_eq!(
        promote_json["team"]["lead_session_id"].as_str(),
        Some(claude_id.as_str())
    );

    // 8. Bind vendor-native session hashes on all 3 members.
    for (target, hash) in [
        ("lead-agy", "agy_h_101"),
        ("dev-claude", "cl_h_202"),
        ("qa-codex", "cx_h_303"),
    ] {
        run_wells_ok_json(
            &sandbox,
            &extra_env,
            &["session", "bind-hash", target, hash, "--json"],
        );
    }

    // 9. Cleanly exit all 3 sessions and stop the daemon.
    for target in ["lead-agy", "dev-claude", "qa-codex"] {
        sandbox
            .run_wells_ok(wells_bin(), &["send", target, "EXIT_NOW"])
            .expect("send EXIT_NOW");
        sandbox
            .run_wells_ok(
                wells_bin(),
                &["wait", target, "--state", "exited", "--timeout", "5"],
            )
            .expect("wait exited");
    }
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    assert!(!sandbox.socket_path().exists());

    // 10. Offline `wells history --json` (daemon is NOT running!).
    let hist_all = run_wells_ok_json(&sandbox, &extra_env, &["history", "--json"]);
    assert_eq!(hist_all["sessions"].as_array().unwrap().len(), 3);

    let hist_codex = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "history", "--agent", "codex", "--team", "alpha", "--limit", "5", "--json",
        ],
    );
    let codex_recs = hist_codex["sessions"].as_array().unwrap();
    assert_eq!(codex_recs.len(), 1);
    assert_eq!(codex_recs[0]["id"].as_str(), Some(codex_id.as_str()));
    assert_eq!(
        codex_recs[0]["meta"]["agent_session_hash"].as_str(),
        Some("cx_h_303")
    );

    // Offline `wells team status` still shows exited members with hashes.
    let offline_status =
        run_wells_ok_json(&sandbox, &extra_env, &["team", "status", "alpha", "--json"]);
    assert_eq!(offline_status["running_count"].as_u64(), Some(0));
    assert_eq!(offline_status["total_count"].as_u64(), Some(3));

    // 11. Restart daemon with `WELLS_AGENTS_CONFIG` and run single-session `wells resume qa-codex`.
    let restart_out = run_wells_with_env(&sandbox, &extra_env, &["server", "start", "--json"]);
    assert!(restart_out.status.success());
    let restart_json: Value = serde_json::from_slice(&restart_out.stdout).unwrap();
    sandbox.track_pgid(restart_json["pid"].as_u64().unwrap() as u32);

    let resumed_codex = run_wells_ok_json(&sandbox, &extra_env, &["resume", "qa-codex", "--json"]);
    assert_eq!(resumed_codex["used_native_hash"].as_bool(), Some(true));
    assert_eq!(
        resumed_codex["resumed_from"].as_str(),
        Some(codex_id.as_str())
    );
    assert_eq!(
        resumed_codex["command"],
        json!([stub_codex.to_str().unwrap(), "resume", "cx_h_303"])
    );
    let new_codex_id = resumed_codex["session"]["id"].as_str().unwrap().to_owned();
    sandbox.track_pgid(resumed_codex["session"]["process"]["pid"].as_u64().unwrap() as u32);
    wait_for_read_contains(&sandbox, "qa-codex", "ARGV:resume cx_h_303").await;

    // 12. Run `wells team revive alpha --json`:
    //     - `qa-codex` is already running -> skipped!
    //     - `dev-claude` (promoted Lead) revived FIRST with `--resume cl_h_202`!
    //     - `lead-agy` (demoted Worker) revived SECOND with `--resume agy_h_101` and parent == new dev-claude!
    let revived = run_wells_ok_json(&sandbox, &extra_env, &["team", "revive", "alpha", "--json"]);
    assert_eq!(revived["skipped"], json!([new_codex_id]));
    let revived_list = revived["revived"].as_array().unwrap();
    assert_eq!(revived_list.len(), 2);

    // Lead revived first.
    assert_eq!(
        revived_list[0]["session"]["name"].as_str(),
        Some("dev-claude")
    );
    assert_eq!(
        revived_list[0]["session"]["meta"]["role"].as_str(),
        Some("lead")
    );
    assert_eq!(revived_list[0]["used_native_hash"].as_bool(), Some(true));
    assert_eq!(
        revived_list[0]["command"],
        json!([stub_claude.to_str().unwrap(), "--resume", "cl_h_202"])
    );
    let new_lead_id = revived_list[0]["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    sandbox.track_pgid(
        revived_list[0]["session"]["process"]["pid"]
            .as_u64()
            .unwrap() as u32,
    );

    // Worker revived second.
    assert_eq!(
        revived_list[1]["session"]["name"].as_str(),
        Some("lead-agy")
    );
    assert_eq!(
        revived_list[1]["session"]["meta"]["role"].as_str(),
        Some("worker")
    );
    assert_eq!(
        revived_list[1]["session"]["meta"]["parent_session_id"].as_str(),
        Some(new_lead_id.as_str())
    );
    assert_eq!(revived_list[1]["used_native_hash"].as_bool(), Some(true));
    assert_eq!(
        revived_list[1]["command"],
        json!([stub_agy.to_str().unwrap(), "--resume", "agy_h_101"])
    );
    sandbox.track_pgid(
        revived_list[1]["session"]["process"]["pid"]
            .as_u64()
            .unwrap() as u32,
    );

    // TeamRecord updated with new lead_session_id.
    assert_eq!(
        revived["team"]["lead_session_id"].as_str(),
        Some(new_lead_id.as_str())
    );

    // Verify both revived processes actually received the native resume CLI args!
    wait_for_read_contains(&sandbox, "dev-claude", "ARGV:--resume cl_h_202").await;
    wait_for_read_contains(&sandbox, "lead-agy", "ARGV:--resume agy_h_101").await;

    // Clean teardown.
    for target in ["dev-claude", "lead-agy", "qa-codex"] {
        let _ = sandbox.run_wells(wells_bin(), &["send", target, "EXIT_NOW"]);
    }
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn team_up_recipe_spawns_lead_and_workers_in_order() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let recipes_dir = sandbox.root_dir().join("recipes");
    fs::create_dir_all(&recipes_dir).expect("create recipes dir");
    let work_dir = sandbox.root_dir().join("proj");
    fs::create_dir_all(&work_dir).expect("create work dir");

    let recipe = json!({
        "name": "platform-squad",
        "notes": "Recipe-launched team",
        "lead": {
            "agent": "agy",
            "name": "squad-lead",
            "task": "Coordinate",
            "command": ["/bin/sh", "-c", "printf 'LEAD_OK\\n'; sleep 30"]
        },
        "workers": [
            {
                "agent": "claude",
                "name": "squad-api",
                "task": "API",
                "command": ["/bin/sh", "-c", "printf 'API_OK\\n'; sleep 30"]
            },
            {
                "agent": "codex",
                "name": "squad-tests",
                "task": "Tests",
                "command": ["/bin/sh", "-c", "printf 'TESTS_OK\\n'; sleep 30"]
            }
        ]
    });
    fs::write(
        recipes_dir.join("platform.json"),
        serde_json::to_string_pretty(&recipe).unwrap(),
    )
    .expect("write recipe");

    let recipes_str = recipes_dir.to_string_lossy().into_owned();
    let extra_env = [(ENV_WELLS_TEAMS_CONFIG_DIR, recipes_str.as_str())];

    let up_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &[
            "team",
            "up",
            "platform",
            "--cwd",
            work_dir.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(up_json["team"]["name"].as_str(), Some("platform-squad"));
    let lead_id = up_json["lead"]["id"].as_str().unwrap().to_owned();
    sandbox.track_pgid(up_json["lead"]["process"]["pid"].as_u64().unwrap() as u32);
    assert_eq!(up_json["lead"]["meta"]["role"].as_str(), Some("lead"));

    let workers = up_json["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    for w in workers {
        sandbox.track_pgid(w["process"]["pid"].as_u64().unwrap() as u32);
        assert_eq!(w["meta"]["role"].as_str(), Some("worker"));
        assert_eq!(
            w["meta"]["parent_session_id"].as_str(),
            Some(lead_id.as_str())
        );
    }

    let status_json = run_wells_ok_json(
        &sandbox,
        &extra_env,
        &["team", "status", "platform-squad", "--json"],
    );
    assert_eq!(status_json["running_count"].as_u64(), Some(3));
    assert_eq!(status_json["total_count"].as_u64(), Some(3));

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[tokio::test]
async fn team_spawn_worktree_creates_isolated_worktree_and_rejects_non_git_dir() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    // 1. Initialize a real temporary git repo with an initial commit.
    let run_clean_git = |dir: &Path, args: &[&str]| {
        let mut cmd = Command::new("git");
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_PREFIX",
        ] {
            cmd.env_remove(var);
        }
        cmd.arg("-C").arg(dir).args(args).output().expect("run git")
    };
    let repo_dir = sandbox.root_dir().join("repo");
    fs::create_dir_all(&repo_dir).expect("create repo dir");
    for git_args in [
        &["init"][..],
        &["config", "user.email", "test@wells.dev"][..],
        &["config", "user.name", "Wells Test"][..],
    ] {
        let out = run_clean_git(&repo_dir, git_args);
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            git_args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fs::write(repo_dir.join("README.md"), "# Test repo\n").expect("write README");
    for git_args in [
        &["add", "README.md"][..],
        &["commit", "-m", "initial commit"][..],
    ] {
        let out = run_clean_git(&repo_dir, git_args);
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            git_args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Create team rooted at the git repo.
    run_wells_ok_json(
        &sandbox,
        &[],
        &[
            "team",
            "create",
            "wt-team",
            "--cwd",
            repo_dir.to_str().unwrap(),
            "--json",
        ],
    );

    // Spawn worker with `--worktree`.
    let spawned = run_wells_ok_json(
        &sandbox,
        &[],
        &[
            "team",
            "spawn",
            "wt-team",
            "--agent",
            "claude",
            "--name",
            "api-worker",
            "--worktree",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "pwd; sleep 30",
        ],
    );
    sandbox.track_pgid(spawned["session"]["process"]["pid"].as_u64().unwrap() as u32);

    let wt_path = spawned["session"]["meta"]["worktree_path"]
        .as_str()
        .expect("worktree_path persisted")
        .to_owned();
    assert!(
        wt_path.ends_with(".worktrees/wells-wt-team-api-worker"),
        "unexpected worktree path: {wt_path}"
    );
    assert!(Path::new(&wt_path).is_dir(), "worktree dir must exist");
    assert_eq!(spawned["session"]["cwd"].as_str(), Some(wt_path.as_str()));
    assert_eq!(
        spawned["worktree"]["branch_name"].as_str(),
        Some("wells/wt-team/api-worker")
    );

    // Verify persisted SessionRecord also has `worktree_path`.
    let log_json = run_wells_ok_json(&sandbox, &[], &["logs", "api-worker", "--json"]);
    assert_eq!(
        log_json["meta"]["worktree_path"].as_str(),
        Some(wt_path.as_str())
    );

    // 2. `--worktree` on a non-git directory fails cleanly without crashing.
    let non_git_dir = sandbox.root_dir().join("plain-dir");
    fs::create_dir_all(&non_git_dir).expect("create plain dir");
    let fail_out = run_wells_with_env(
        &sandbox,
        &[],
        &[
            "team",
            "spawn",
            "wt-team",
            "--agent",
            "codex",
            "--name",
            "bad-wt",
            "--worktree",
            "--cwd",
            non_git_dir.to_str().unwrap(),
            "--",
            "/bin/sh",
            "-c",
            "sleep 5",
        ],
    );
    assert!(
        !fail_out.status.success(),
        "--worktree on non-git dir must fail"
    );
    let stderr = String::from_utf8_lossy(&fail_out.stderr);
    assert!(
        stderr.contains("not inside a git repository"),
        "unexpected stderr: {stderr}"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero process leaks");
}

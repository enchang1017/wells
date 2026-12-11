use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::Value;
use wells_core::ENV_STUCK_SECS;
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn write_executable_script(path: &std::path::Path, body: &str) {
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[tokio::test]
async fn report_needs_you_with_choices_attention_queue_and_quick_reply() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let reply_log = sandbox.root_dir().join("reply_received.txt");
    let script = sandbox.bin_dir().join("interactive_worker.sh");
    write_executable_script(
        &script,
        &format!(
            "#!/bin/sh\nprintf 'READY_FOR_APPROVAL\\n'\nIFS= read -r answer\nprintf '%s\\n' \"$answer\" > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\nprintf 'GOT_REPLY:%s\\n' \"$answer\"\nsleep 30\n",
            reply_log.display()
        ),
    );

    // Spawn worker with team, role, and agent metadata.
    let spawn_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "deploy-worker",
                "--agent",
                "claude",
                "--team",
                "release",
                "--role",
                "worker",
                "--json",
                "--",
                script.to_str().expect("utf8 path"),
            ],
        )
        .expect("spawn deploy-worker");
    let spawned: Value = serde_json::from_slice(&spawn_out.stdout).expect("spawn JSON");
    let session_id = spawned["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let pid = spawned["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);

    // Wait until the worker prints its ready marker so stdin read is armed.
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(25),
        "worker ready output",
        || {
            let ready = sandbox
                .run_wells(wells_bin(), &["read", "deploy-worker"])
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| {
                    let text = String::from_utf8_lossy(&out.stdout);
                    text.contains("READY_FOR_APPROVAL").then_some(())
                });
            std::future::ready(ready)
        },
    )
    .await
    .expect("worker printed READY_FOR_APPROVAL");

    // 1. Report needs_you with explicit choices.
    let report_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "deploy-worker",
                "--state",
                "needs_you",
                "--app",
                "claude",
                "--message",
                "Approve deploy?",
                "--choice",
                "y",
                "--choice",
                "n",
                "--json",
            ],
        )
        .expect("wells report needs_you");
    let reported: Value = serde_json::from_slice(&report_out.stdout).expect("report JSON");
    assert_eq!(reported["status"]["state"].as_str(), Some("blocked"));
    assert_eq!(
        reported["status"]["attention"]["reason"].as_str(),
        Some("Approve deploy?")
    );
    assert_eq!(
        reported["status"]["attention"]["choices"],
        serde_json::json!(["y", "n"])
    );
    assert_eq!(
        reported["status"]["attention"]["inferred"].as_bool(),
        Some(false)
    );

    // 2. `wells attention --json` returns the item with team/role/choices.
    let attn_out = sandbox
        .run_wells_ok(wells_bin(), &["attention", "--json"])
        .expect("wells attention --json");
    let items: Value = serde_json::from_slice(&attn_out.stdout).expect("attention JSON array");
    let arr = items.as_array().expect("attention array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(arr[0]["name"].as_str(), Some("deploy-worker"));
    assert_eq!(arr[0]["agent_kind"].as_str(), Some("claude"));
    assert_eq!(arr[0]["team_name"].as_str(), Some("release"));
    assert_eq!(arr[0]["role"].as_str(), Some("worker"));
    assert_eq!(
        arr[0]["attention"]["reason"].as_str(),
        Some("Approve deploy?")
    );
    assert_eq!(
        arr[0]["attention"]["choices"],
        serde_json::json!(["y", "n"])
    );
    assert_eq!(arr[0]["attention"]["inferred"].as_bool(), Some(false));

    // Verify human output and `--team` filter.
    let attn_human = sandbox
        .run_wells_ok(wells_bin(), &["attention", "--team", "release"])
        .expect("wells attention human");
    let human_text = String::from_utf8_lossy(&attn_human.stdout);
    assert!(human_text.contains("[claude] deploy-worker"));
    assert!(human_text.contains("team:release (worker)"));
    assert!(human_text.contains("Approve deploy?"));
    assert!(human_text.contains("choices: [y, n]"));

    let attn_other_team = sandbox
        .run_wells_ok(wells_bin(), &["attention", "--team", "other", "--json"])
        .expect("wells attention other team");
    let other_items: Value =
        serde_json::from_slice(&attn_other_team.stdout).expect("other team JSON");
    assert_eq!(other_items.as_array().map(Vec::len), Some(0));

    // 3. `wells reply deploy-worker y --json` writes to PTY, clears attention, and transitions to working.
    let reply_out = sandbox
        .run_wells_ok(wells_bin(), &["reply", "deploy-worker", "y", "--json"])
        .expect("wells reply");
    let reply_json: Value = serde_json::from_slice(&reply_out.stdout).expect("reply JSON");
    assert_eq!(reply_json["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(reply_json["bytes_written"].as_u64(), Some(2));
    assert_eq!(reply_json["status"]["state"].as_str(), Some("working"));
    assert!(reply_json["status"].get("attention").is_none());

    // Confirm the child process actually received `y` on stdin.
    let received = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "child received quick reply",
        || std::future::ready(fs::read_to_string(&reply_log).ok()),
    )
    .await
    .expect("child received reply");
    assert_eq!(received.trim(), "y");

    // 4. `wells attention --json` is now empty.
    let attn_after = sandbox
        .run_wells_ok(wells_bin(), &["attention", "--json"])
        .expect("wells attention after reply");
    let after_items: Value =
        serde_json::from_slice(&attn_after.stdout).expect("attention after JSON");
    assert_eq!(after_items.as_array().map(Vec::len), Some(0));

    sandbox
        .stop_wells_daemon(wells_bin())
        .expect("stop daemon cleanly");
}

#[tokio::test]
async fn daemon_stuck_detector_infers_needs_you_and_quick_reply_resolves_it() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");

    // Start daemon with short WELLS_STUCK_SECS=1 threshold.
    let start_out = sandbox
        .command(wells_bin())
        .env(ENV_STUCK_SECS, "1")
        .args(["server", "start", "--json"])
        .output()
        .expect("start daemon with WELLS_STUCK_SECS=1");
    assert!(
        start_out.status.success(),
        "daemon start failed: stderr={}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let start_json: Value = serde_json::from_slice(&start_out.stdout).expect("start JSON");
    let daemon_pid = start_json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(daemon_pid);

    let reply_log = sandbox.root_dir().join("migration_reply.txt");
    let script = sandbox.bin_dir().join("migration_prompt.sh");
    write_executable_script(
        &script,
        &format!(
            "#!/bin/sh\nprintf 'Checking schema...\\nProceed with migration? [y/N] '\nIFS= read -r answer\nprintf '%s\\n' \"$answer\" > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\nprintf 'MIGRATION_CONFIRMED:%s\\n' \"$answer\"\nsleep 30\n",
            reply_log.display()
        ),
    );

    let spawn_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                "migrator",
                "--agent",
                "codex",
                "--json",
                "--",
                script.to_str().expect("utf8 path"),
            ],
        )
        .expect("spawn migrator");
    let spawned: Value = serde_json::from_slice(&spawn_out.stdout).expect("spawn JSON");
    let session_id = spawned["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let child_pid = spawned["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(child_pid);

    // Transition session into `working` so stuck detection monitors it.
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report", "--target", "migrator", "--state", "working", "--app", "codex",
            ],
        )
        .expect("report migrator working");

    // Wait for daemon background sweep to infer Blocked + attention.inferred == true.
    let inferred_item = wait_until(
        Duration::from_secs(6),
        Duration::from_millis(100),
        "inferred needs_you attention item",
        || {
            let found = sandbox
                .run_wells(wells_bin(), &["attention", "--json"])
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| serde_json::from_slice::<Value>(&out.stdout).ok())
                .and_then(|parsed| parsed.as_array().and_then(|arr| arr.first()).cloned());
            std::future::ready(found)
        },
    )
    .await
    .expect("daemon must infer needs_you for interactive prompt");

    assert_eq!(
        inferred_item["session_id"].as_str(),
        Some(session_id.as_str())
    );
    assert_eq!(inferred_item["name"].as_str(), Some("migrator"));
    assert_eq!(inferred_item["attention"]["inferred"].as_bool(), Some(true));
    assert_eq!(
        inferred_item["attention"]["choices"],
        serde_json::json!(["y", "n"])
    );
    assert!(
        inferred_item["attention"]["reason"]
            .as_str()
            .is_some_and(|r| r.contains("Proceed with migration? [y/N]")),
        "unexpected inferred reason: {inferred_item}"
    );

    // Human output includes `[inferred]` tag.
    let human_out = sandbox
        .run_wells_ok(wells_bin(), &["attention"])
        .expect("wells attention human");
    let human_text = String::from_utf8_lossy(&human_out.stdout);
    assert!(
        human_text.contains("[inferred]"),
        "expected [inferred] in human output:\n{human_text}"
    );

    // Resolve via `wells reply migrator y`.
    let reply_out = sandbox
        .run_wells_ok(wells_bin(), &["reply", "migrator", "y", "--json"])
        .expect("wells reply migrator y");
    let reply_json: Value = serde_json::from_slice(&reply_out.stdout).expect("reply JSON");
    assert_eq!(reply_json["status"]["state"].as_str(), Some("working"));
    assert!(reply_json["status"].get("attention").is_none());

    let received = wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "migrator received y",
        || std::future::ready(fs::read_to_string(&reply_log).ok()),
    )
    .await
    .expect("migrator must receive reply");
    assert_eq!(received.trim(), "y");

    let attn_after = sandbox
        .run_wells_ok(wells_bin(), &["attention", "--json"])
        .expect("wells attention after quick reply");
    let after_items: Value =
        serde_json::from_slice(&attn_after.stdout).expect("attention after JSON");
    assert_eq!(after_items.as_array().map(Vec::len), Some(0));

    sandbox
        .stop_wells_daemon(wells_bin())
        .expect("stop daemon cleanly");
}

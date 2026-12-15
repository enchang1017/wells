use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use wells_core::ENV_WELLS_TEMPLATES_DIR;
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).expect("write test script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x test script");
}

fn start_daemon_and_track(sandbox: &mut TestSandbox) -> u32 {
    let out = sandbox
        .command(wells_bin())
        .args(["server", "start", "--json"])
        .output()
        .expect("run wells server start");
    assert!(
        out.status.success(),
        "server start failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid server start JSON");
    let pid = json["pid"].as_u64().expect("daemon pid") as u32;
    sandbox.track_pgid(pid);
    pid
}

fn stop_daemon_and_assert_clean(sandbox: &mut TestSandbox) {
    let out = sandbox
        .command(wells_bin())
        .args(["server", "stop", "--force", "--json"])
        .output()
        .expect("run wells server stop");
    assert!(
        out.status.success(),
        "server stop failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    sandbox
        .assert_no_leaks()
        .expect("zero orphaned daemon or session processes");
}

fn read_plain(sandbox: &TestSandbox, target: &str) -> String {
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

async fn wait_for_plain(sandbox: &TestSandbox, target: &str, needle: &str) {
    let desc = format!("{target} output contains {needle:?}");
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(25),
        &desc,
        || async { read_plain(sandbox, target).contains(needle).then_some(()) },
    )
    .await
    .unwrap_or_else(|err| panic!("{desc}: {err}"));
}

#[test]
fn template_ls_and_show_discover_personal_and_project_with_shadowing_offline() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let personal_dir = sandbox.root_dir().join("personal-templates");
    let project_cwd = sandbox.root_dir().join("project-repo");
    let project_dir = project_cwd.join(".wells").join("templates");
    fs::create_dir_all(&personal_dir).expect("create personal dir");
    fs::create_dir_all(&project_dir).expect("create project dir");

    // Personal templates: `reviewer` (will be shadowed by project) and `personal-json`.
    fs::write(
        personal_dir.join("reviewer.md"),
        r#"---
description: Personal reviewer
agent: claude
labels:
  origin: personal
---
Personal review instructions.
"#,
    )
    .expect("write personal reviewer");

    fs::write(
        personal_dir.join("personal-json.json"),
        r#"{
  "description": "Personal JSON helper",
  "agent": "codex",
  "args": ["--quiet"],
  "labels": { "tier": "personal" },
  "first_message_mode": "stdin",
  "ready_timeout_ms": 3000,
  "ready_pattern": "READY>",
  "body": "Follow personal JSON checklist."
}"#,
    )
    .expect("write personal json");

    // Project template `reviewer` overrides personal `reviewer`.
    fs::write(
        project_dir.join("reviewer.md"),
        r#"---
description: Project Rust reviewer
agent: claude
args: ["--print"]
labels:
  origin: project
  lang: rust
first_message_mode: arg
---
Project review instructions.
"#,
    )
    .expect("write project reviewer");

    // `wells template ls --json` works completely offline (no daemon started).
    let ls_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "ls",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run wells template ls");
    assert!(
        ls_out.status.success(),
        "template ls failed: stderr={}",
        String::from_utf8_lossy(&ls_out.stderr)
    );
    let ls_json: Value = serde_json::from_slice(&ls_out.stdout).expect("valid ls JSON");
    let templates = ls_json["templates"].as_array().expect("templates array");
    assert_eq!(templates.len(), 2);

    assert_eq!(templates[0]["name"].as_str(), Some("personal-json"));
    assert_eq!(templates[0]["scope"].as_str(), Some("personal"));
    assert_eq!(templates[0]["shadows_personal"].as_bool(), Some(false));
    assert_eq!(templates[0]["first_message_mode"].as_str(), Some("stdin"));

    assert_eq!(templates[1]["name"].as_str(), Some("reviewer"));
    assert_eq!(templates[1]["scope"].as_str(), Some("project"));
    assert_eq!(templates[1]["shadows_personal"].as_bool(), Some(true));
    assert_eq!(
        templates[1]["description"].as_str(),
        Some("Project Rust reviewer")
    );

    // `wells template show reviewer --task "..." --json` previews the project version.
    let show_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "show",
            "reviewer",
            "--task",
            "Audit crates/wells-core",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run wells template show");
    assert!(
        show_out.status.success(),
        "template show failed: stderr={}",
        String::from_utf8_lossy(&show_out.stderr)
    );
    let show_json: Value = serde_json::from_slice(&show_out.stdout).expect("valid show JSON");
    assert_eq!(show_json["scope"].as_str(), Some("project"));
    assert_eq!(show_json["agent_kind"].as_str(), Some("claude"));
    assert_eq!(show_json["first_message_mode"].as_str(), Some("arg"));
    assert_eq!(
        show_json["composed_message"].as_str(),
        Some("Project review instructions.\n\nAudit crates/wells-core")
    );
    assert_eq!(
        show_json["command"],
        serde_json::json!([
            "claude",
            "--print",
            "Project review instructions.\n\nAudit crates/wells-core"
        ])
    );
    assert_eq!(
        show_json["labels"]["wells.template"].as_str(),
        Some("reviewer")
    );
    assert_eq!(show_json["labels"]["origin"].as_str(), Some("project"));
    assert_eq!(show_json["labels"]["lang"].as_str(), Some("rust"));

    // Human-readable `ls` and `show` render clearly without errors.
    let ls_human = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args(["template", "ls", "--cwd", project_cwd.to_str().unwrap()])
        .output()
        .expect("run wells template ls human");
    assert!(ls_human.status.success());
    let ls_text = String::from_utf8_lossy(&ls_human.stdout);
    assert!(ls_text.contains("reviewer") && ls_text.contains("project (overrides)"));
    assert!(ls_text.contains("personal-json") && ls_text.contains("personal"));

    let show_human = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "show",
            "reviewer",
            "--task",
            "Quick check",
            "--cwd",
            project_cwd.to_str().unwrap(),
        ])
        .output()
        .expect("run wells template show human");
    assert!(show_human.status.success());
    let show_text = String::from_utf8_lossy(&show_human.stdout);
    assert!(show_text.contains("Template:    reviewer (project)"));
    assert!(show_text.contains("Quick check"));

    // Path traversal is rejected cleanly.
    let bad_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "show",
            "../personal-templates/reviewer",
            "--cwd",
            project_cwd.to_str().unwrap(),
        ])
        .output()
        .expect("run wells template show traversal");
    assert!(!bad_out.status.success());
    let stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        stderr.contains("not a safe identifier"),
        "expected safe identifier error, got: {stderr}"
    );
}

#[tokio::test]
async fn template_run_arg_mode_passes_composed_prompt_as_launch_argument() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let personal_dir = sandbox.root_dir().join("personal-tpl");
    let project_cwd = sandbox.root_dir().join("repo-arg");
    let project_dir = project_cwd.join(".wells").join("templates");
    fs::create_dir_all(&personal_dir).expect("create personal dir");
    fs::create_dir_all(&project_dir).expect("create project dir");

    // Stub agent prints all positional args and waits briefly for readback.
    let stub_script = sandbox.root_dir().join("arg-agent.sh");
    write_executable(
        &stub_script,
        r#"#!/bin/sh
echo "ARGC=$#"
i=1
for arg in "$@"; do
  echo "ARG_${i}=${arg}"
  i=$((i + 1))
done
echo "ARG_DONE"
sleep 5
"#,
    );

    let tpl_content = format!(
        "---\ndescription: Arg delivery stub\nagent: claude\ncommand:\n  - /bin/sh\n  - {}\nargs:\n  - --fixed-flag\nlabels:\n  team: qa\n  env: staging\nfirst_message_mode: arg\n---\nFollow the checklist carefully.\n",
        stub_script.display()
    );
    fs::write(project_dir.join("arg-worker.md"), tpl_content).expect("write arg template");

    let run_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "run",
            "arg-worker",
            "Fix issue #99",
            "--bg",
            "--name",
            "arg-sess",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--label",
            "env=prod",
            "--label",
            "ticket=99",
            "--json",
        ])
        .output()
        .expect("run wells template run arg");
    assert!(
        run_out.status.success(),
        "template run arg failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );

    let run_json: Value = serde_json::from_slice(&run_out.stdout).expect("valid run JSON");
    let pid = run_json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);

    assert_eq!(run_json["template"]["name"].as_str(), Some("arg-worker"));
    assert_eq!(run_json["template"]["scope"].as_str(), Some("project"));
    assert_eq!(run_json["first_message"]["mode"].as_str(), Some("arg"));
    assert_eq!(run_json["first_message"]["sent"].as_bool(), Some(true));
    assert_eq!(
        run_json["first_message"]["status"].as_str(),
        Some("passed_as_arg")
    );
    assert_eq!(
        run_json["session"]["meta"]["agent_kind"].as_str(),
        Some("claude")
    );
    assert_eq!(
        run_json["session"]["labels"]["wells.template"].as_str(),
        Some("arg-worker")
    );
    assert_eq!(run_json["session"]["labels"]["team"].as_str(), Some("qa"));
    assert_eq!(run_json["session"]["labels"]["env"].as_str(), Some("prod"));
    assert_eq!(run_json["session"]["labels"]["ticket"].as_str(), Some("99"));
    assert_eq!(
        run_json["session"]["labels"]["wells.first_message.status"].as_str(),
        Some("passed_as_arg")
    );

    // Verify the spawned process actually received `--fixed-flag` and the composed body+task arg!
    wait_for_plain(&sandbox, "arg-sess", "ARG_DONE").await;
    let output = read_plain(&sandbox, "arg-sess");
    assert!(
        output.contains("ARG_1=--fixed-flag"),
        "expected ARG_1=--fixed-flag in output:\n{output}"
    );
    assert!(
        output.contains("ARG_2=Follow the checklist carefully."),
        "expected template body in ARG_2:\n{output}"
    );
    assert!(
        output.contains("Fix issue #99"),
        "expected runtime task in ARG_2:\n{output}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn template_run_stdin_mode_delivers_once_after_ready_pattern_and_osc7501() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let personal_dir = sandbox.root_dir().join("personal-stdin");
    let project_cwd = sandbox.root_dir().join("repo-stdin");
    let project_dir = project_cwd.join(".wells").join("templates");
    fs::create_dir_all(&personal_dir).expect("create personal dir");
    fs::create_dir_all(&project_dir).expect("create project dir");

    // 1. Pattern-based ready mock agent: boots, prints `PROMPT_READY>`, counts stdin lines.
    let pattern_log = sandbox.root_dir().join("pattern-stdin.log");
    let pattern_script = sandbox.root_dir().join("pattern-agent.sh");
    write_executable(
        &pattern_script,
        &format!(
            r#"#!/bin/sh
sleep 0.1
echo "PROMPT_READY>"
count=0
while IFS= read -r line; do
  count=$((count + 1))
  printf '%s\n' "$line" >> "{}"
  echo "RECV_${{count}}=${{line}}"
done
"#,
            pattern_log.display()
        ),
    );

    fs::write(
        project_dir.join("pattern-stdin.md"),
        format!(
            "---\nagent: shell\ncommand: [\"/bin/sh\", \"{}\"]\nfirst_message_mode: stdin\nready_timeout_ms: 4000\nready_pattern: \"^PROMPT_READY>$\"\n---\nTemplate line.\n",
            pattern_script.display()
        ),
    )
    .expect("write pattern-stdin template");

    let run1 = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "run",
            "pattern-stdin",
            "Runtime task alpha",
            "--bg",
            "--name",
            "stdin-pattern",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run wells template run stdin pattern");
    assert!(
        run1.status.success(),
        "stdin pattern run failed: stderr={}",
        String::from_utf8_lossy(&run1.stderr)
    );
    let json1: Value = serde_json::from_slice(&run1.stdout).expect("valid stdin pattern JSON");
    let pid1 = json1["session"]["process"]["pid"].as_u64().expect("pid1") as u32;
    sandbox.track_pgid(pid1);

    assert_eq!(json1["first_message"]["mode"].as_str(), Some("stdin"));
    assert_eq!(json1["first_message"]["sent"].as_bool(), Some(true));
    assert_eq!(
        json1["first_message"]["status"].as_str(),
        Some("sent_after_ready")
    );
    assert_eq!(
        json1["session"]["labels"]["wells.first_message.status"].as_str(),
        Some("sent_after_ready")
    );

    wait_for_plain(&sandbox, "stdin-pattern", "Runtime task alpha").await;
    let logged = fs::read_to_string(&pattern_log).expect("read pattern stdin log");
    assert_eq!(
        logged.matches("Template line.").count(),
        1,
        "first message must be delivered exactly once; log={logged:?}"
    );
    assert_eq!(
        logged.matches("Runtime task alpha").count(),
        1,
        "runtime task must be delivered exactly once; log={logged:?}"
    );

    // 2. OSC 7501 `idle` ready mock agent (NO ready_pattern configured).
    let osc_script = sandbox.root_dir().join("osc-agent.sh");
    write_executable(
        &osc_script,
        r#"#!/bin/sh
sleep 0.1
printf '\033]7501;state=idle;app=mock;msg=booted\007'
if IFS= read -r line; then
  echo "OSC_RECEIVED=${line}"
fi
sleep 5
"#,
    );

    fs::write(
        personal_dir.join("osc-stdin.json"),
        serde_json::json!({
            "description": "OSC ready template",
            "agent": "codex",
            "command": ["/bin/sh", osc_script.to_str().unwrap()],
            "first_message_mode": "stdin",
            "ready_timeout_ms": 4000,
            "body": "OSC_SINGLE_LINE_PROMPT"
        })
        .to_string(),
    )
    .expect("write osc-stdin template");

    let run2 = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "run",
            "osc-stdin",
            "--bg",
            "--name",
            "stdin-osc",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run wells template run stdin osc");
    assert!(
        run2.status.success(),
        "stdin osc run failed: stderr={}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let json2: Value = serde_json::from_slice(&run2.stdout).expect("valid stdin osc JSON");
    let pid2 = json2["session"]["process"]["pid"].as_u64().expect("pid2") as u32;
    sandbox.track_pgid(pid2);

    assert_eq!(json2["first_message"]["mode"].as_str(), Some("stdin"));
    assert_eq!(json2["first_message"]["sent"].as_bool(), Some(true));
    assert_eq!(
        json2["first_message"]["status"].as_str(),
        Some("sent_after_ready")
    );
    assert!(
        json2["first_message"]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("osc7501"),
        "expected osc7501 detail, got: {json2}"
    );

    wait_for_plain(&sandbox, "stdin-osc", "OSC_RECEIVED=OSC_SINGLE_LINE_PROMPT").await;

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn template_run_stdin_mode_timeout_and_early_exit_never_send_and_are_inspectable() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let personal_dir = sandbox.root_dir().join("personal-fail");
    let project_cwd = sandbox.root_dir().join("repo-fail");
    let project_dir = project_cwd.join(".wells").join("templates");
    fs::create_dir_all(&personal_dir).expect("create personal dir");
    fs::create_dir_all(&project_dir).expect("create project dir");

    // 1. Silent agent that NEVER emits OSC 7501 or ready banner, and logs any stdin received.
    let silent_stdin_log = sandbox.root_dir().join("silent-stdin.log");
    let silent_script = sandbox.root_dir().join("silent-agent.sh");
    write_executable(
        &silent_script,
        &format!(
            r#"#!/bin/sh
echo "SILENT_BOOT"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{}"
done
"#,
            silent_stdin_log.display()
        ),
    );

    fs::write(
        project_dir.join("silent-worker.md"),
        format!(
            "---\nagent: shell\ncommand: [\"/bin/sh\", \"{}\"]\nfirst_message_mode: stdin\nready_pattern: \"NEVER_PRINTED\"\n---\nDO_NOT_SEND_ON_TIMEOUT\n",
            silent_script.display()
        ),
    )
    .expect("write silent-worker template");

    let timeout_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "run",
            "silent-worker",
            "--bg",
            "--name",
            "timed-out-sess",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--ready-timeout-ms",
            "400",
            "--json",
        ])
        .output()
        .expect("run wells template run timeout");

    assert_eq!(
        timeout_out.status.code(),
        Some(124),
        "expected timeout exit code 124, got {:?}; stderr={}",
        timeout_out.status.code(),
        String::from_utf8_lossy(&timeout_out.stderr)
    );

    let timeout_json: Value =
        serde_json::from_slice(&timeout_out.stdout).expect("timeout output must be valid JSON");
    let pid = timeout_json["session"]["process"]["pid"]
        .as_u64()
        .expect("pid") as u32;
    sandbox.track_pgid(pid);

    assert_eq!(
        timeout_json["first_message"]["mode"].as_str(),
        Some("stdin")
    );
    assert_eq!(timeout_json["first_message"]["sent"].as_bool(), Some(false));
    assert_eq!(
        timeout_json["first_message"]["status"].as_str(),
        Some("timed_out")
    );
    assert!(
        timeout_json["first_message"]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("400ms"),
        "expected timeout detail, got: {timeout_json}"
    );
    assert_eq!(
        timeout_json["session"]["labels"]["wells.template"].as_str(),
        Some("silent-worker")
    );
    assert_eq!(
        timeout_json["session"]["labels"]["wells.first_message.status"].as_str(),
        Some("timed_out")
    );

    // Inspectable later via `wells ls --label wells.first_message.status=timed_out --json`!
    let ls_timed_out = sandbox
        .command(wells_bin())
        .args([
            "ls",
            "--label",
            "wells.first_message.status=timed_out",
            "--json",
        ])
        .output()
        .expect("run wells ls --label");
    assert!(ls_timed_out.status.success());
    let ls_json: Value = serde_json::from_slice(&ls_timed_out.stdout).expect("valid ls JSON");
    let matched = ls_json["sessions"].as_array().expect("sessions array");
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0]["name"].as_str(), Some("timed-out-sess"));

    // Confirm ZERO bytes were written to stdin (never sent, never retried!).
    assert!(
        !silent_stdin_log.exists(),
        "timed-out session must never receive stdin writes"
    );

    // 2. Early-exit agent exits immediately before becoming ready.
    let exit_script = sandbox.root_dir().join("early-exit.sh");
    write_executable(
        &exit_script,
        r#"#!/bin/sh
echo "CRASHING_EARLY"
exit 2
"#,
    );
    fs::write(
        project_dir.join("early-exit.md"),
        format!(
            "---\nagent: shell\ncommand: [\"/bin/sh\", \"{}\"]\nfirst_message_mode: stdin\nready_timeout_ms: 3000\n---\nDO_NOT_SEND_ON_EXIT\n",
            exit_script.display()
        ),
    )
    .expect("write early-exit template");

    let exit_out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &personal_dir)
        .args([
            "template",
            "run",
            "early-exit",
            "--bg",
            "--name",
            "exited-sess",
            "--cwd",
            project_cwd.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run wells template run early exit");
    assert!(
        !exit_out.status.success(),
        "early exit before ready must return non-zero exit code"
    );
    let exit_json: Value =
        serde_json::from_slice(&exit_out.stdout).expect("early-exit output must be valid JSON");
    assert_eq!(exit_json["first_message"]["sent"].as_bool(), Some(false));
    assert_eq!(
        exit_json["first_message"]["status"].as_str(),
        Some("session_exited_before_ready")
    );
    assert_eq!(
        exit_json["session"]["labels"]["wells.first_message.status"].as_str(),
        Some("session_exited_before_ready")
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

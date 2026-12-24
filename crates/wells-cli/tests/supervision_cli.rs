use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use wells_core::{DaemonClient, is_process_group_alive};
use wells_protocol::{SessionAttachParams, SessionReadParams};
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn write_line_echo_agent(sandbox: &TestSandbox, name: &str) -> std::path::PathBuf {
    let script = sandbox.bin_dir().join(format!("{name}.sh"));
    let body = "#!/bin/sh\nprintf 'READY\\n'\nwhile IFS= read -r line; do\n  printf 'GOT:%s\\n' \"$line\"\ndone\n";
    fs::write(&script, body).expect("write echo agent script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    script
}

fn spawn_session(
    sandbox: &mut TestSandbox,
    name: &str,
    parent: Option<&str>,
    cmd: &[&str],
) -> (String, String, u32) {
    let mut args = vec!["run", "--bg", "--name", name, "--json"];
    if let Some(p) = parent {
        args.push("--parent");
        args.push(p);
    }
    args.push("--");
    args.extend_from_slice(cmd);

    let out = sandbox
        .run_wells_ok(wells_bin(), &args)
        .expect("spawn session");
    let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    let sid = json["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let addr = json["session"]["address"]
        .as_str()
        .expect("short address")
        .to_owned();
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
    (sid, addr, pid)
}

async fn read_plain_output(sandbox: &TestSandbox, target: &str) -> String {
    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect daemon");
    client
        .session_read(&SessionReadParams {
            target: target.to_owned(),
            lines: None,
            raw: false,
        })
        .await
        .expect("session.read")
        .content
}

async fn wait_for_plain_contains(sandbox: &TestSandbox, target: &str, needle: &str) {
    let socket_path = sandbox.socket_path().to_path_buf();
    let target_owned = target.to_owned();
    let needle_owned = needle.to_owned();
    wait_until(
        Duration::from_secs(4),
        Duration::from_millis(20),
        &format!("session {target} output contains {needle:?}"),
        || {
            let socket_path = socket_path.clone();
            let target_owned = target_owned.clone();
            let needle_owned = needle_owned.clone();
            async move {
                let mut client = DaemonClient::connect(&socket_path).await.ok()?;
                let read = client
                    .session_read(&SessionReadParams {
                        target: target_owned,
                        lines: None,
                        raw: false,
                    })
                    .await
                    .ok()?;
                read.content.contains(&needle_owned).then_some(())
            }
        },
    )
    .await
    .expect("session output reached expected text");
}

#[tokio::test]
async fn supervise_all_and_any_with_parent_expansion_and_exact_exit_codes() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let (parent_id, _p_addr, _) =
        spawn_session(&mut sandbox, "lead", None, &["/bin/sh", "-c", "sleep 30"]);
    // Turn off parent notifications for this pure supervision test.
    let off = sandbox
        .run_wells_ok(wells_bin(), &["parent-notify", "lead", "--off", "--json"])
        .expect("disable parent notify");
    let off_json: Value = serde_json::from_slice(&off.stdout).expect("parent-notify JSON");
    assert_eq!(off_json["enabled"].as_bool(), Some(false));

    let (_c1, _, _) = spawn_session(
        &mut sandbox,
        "ok-1",
        Some(&parent_id),
        &["/bin/sh", "-c", "echo ok1; exit 0"],
    );
    let (_c2, _, _) = spawn_session(
        &mut sandbox,
        "ok-2",
        Some(&parent_id),
        &["/bin/sh", "-c", "echo ok2; exit 0"],
    );

    // 1. Expand all children via `$WELLS_SESSION_ID` auto-parent fallback (`--all` default).
    let sup_ok = sandbox
        .command(wells_bin())
        .env("WELLS_SESSION_ID", &parent_id)
        .args(["supervise", "--timeout-ms", "5000", "--json"])
        .output()
        .expect("run wells supervise");
    assert_eq!(
        sup_ok.status.code(),
        Some(0),
        "expected exit 0; stdout={} stderr={}",
        String::from_utf8_lossy(&sup_ok.stdout),
        String::from_utf8_lossy(&sup_ok.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&sup_ok.stdout).expect("supervise JSON");
    assert_eq!(ok_json["status"].as_str(), Some("completed"));
    assert_eq!(
        ok_json["parent_session_id"].as_str(),
        Some(parent_id.as_str())
    );
    let children = ok_json["children"].as_array().expect("children array");
    assert_eq!(children.len(), 2);
    assert_eq!(children[0]["exit_code"].as_i64(), Some(0));
    assert_eq!(children[1]["exit_code"].as_i64(), Some(0));

    // 2. `--any` resolves immediately on a fast non-zero child while sibling stays running.
    let (_slow, _, _) = spawn_session(
        &mut sandbox,
        "slow-worker",
        Some(&parent_id),
        &["/bin/sh", "-c", "sleep 30"],
    );
    let (fail_id, _, _) = spawn_session(
        &mut sandbox,
        "fail-worker",
        Some(&parent_id),
        &["/bin/sh", "-c", "echo boom; exit 7"],
    );

    let sup_any = sandbox
        .run_wells(
            wells_bin(),
            &[
                "supervise",
                "slow-worker",
                "fail-worker",
                "--any",
                "--timeout-ms",
                "5000",
                "--json",
            ],
        )
        .expect("run wells supervise --any");
    assert_eq!(
        sup_any.status.code(),
        Some(1),
        "expected exit 1 on failed child; stdout={} stderr={}",
        String::from_utf8_lossy(&sup_any.stdout),
        String::from_utf8_lossy(&sup_any.stderr)
    );
    let any_json: Value = serde_json::from_slice(&sup_any.stdout).expect("supervise --any JSON");
    assert_eq!(any_json["status"].as_str(), Some("failed"));
    assert_eq!(
        any_json["trigger_session_id"].as_str(),
        Some(fail_id.as_str())
    );
    let any_children = any_json["children"].as_array().expect("children");
    assert_eq!(any_children[0]["process"]["kind"].as_str(), Some("running"));
    assert_eq!(any_children[1]["exit_code"].as_i64(), Some(7));

    // 3. `--all` with mixed exit-0 and exit-42 children returns exit 1 with exact codes.
    let (_ok3, _, _) = spawn_session(
        &mut sandbox,
        "mix-ok",
        Some(&parent_id),
        &["/bin/sh", "-c", "exit 0"],
    );
    let (_bad3, _, _) = spawn_session(
        &mut sandbox,
        "mix-bad",
        Some(&parent_id),
        &["/bin/sh", "-c", "exit 42"],
    );
    let sup_mix = sandbox
        .run_wells(
            wells_bin(),
            &[
                "supervise",
                "mix-ok",
                "mix-bad",
                "--timeout-ms",
                "5000",
                "--json",
            ],
        )
        .expect("run wells supervise mixed");
    assert_eq!(sup_mix.status.code(), Some(1));
    let mix_json: Value = serde_json::from_slice(&sup_mix.stdout).expect("mixed JSON");
    assert_eq!(mix_json["status"].as_str(), Some("failed"));
    assert_eq!(mix_json["children"][0]["exit_code"].as_i64(), Some(0));
    assert_eq!(mix_json["children"][1]["exit_code"].as_i64(), Some(42));

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn supervise_output_condition_substring_regex_and_needs_you() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    // 1. Substring output match triggers exit code 3 with exact child & matched line.
    let (sub_id, _, _) = spawn_session(
        &mut sandbox,
        "sub-worker",
        None,
        &[
            "/bin/sh",
            "-c",
            "echo starting; sleep 0.15; echo DEPLOY_READY_42; sleep 30",
        ],
    );
    let sub_out = sandbox
        .run_wells(
            wells_bin(),
            &[
                "supervise",
                "sub-worker",
                "--match",
                "DEPLOY_READY",
                "--timeout-ms",
                "5000",
                "--json",
            ],
        )
        .expect("supervise substring match");
    assert_eq!(
        sub_out.status.code(),
        Some(3),
        "expected exit 3 (output_matched); stdout={} stderr={}",
        String::from_utf8_lossy(&sub_out.stdout),
        String::from_utf8_lossy(&sub_out.stderr)
    );
    let sub_json: Value = serde_json::from_slice(&sub_out.stdout).expect("sub JSON");
    assert_eq!(sub_json["status"].as_str(), Some("output_matched"));
    assert_eq!(
        sub_json["output_match"]["session_id"].as_str(),
        Some(sub_id.as_str())
    );
    assert_eq!(
        sub_json["output_match"]["matched_line"].as_str(),
        Some("DEPLOY_READY_42")
    );
    assert_eq!(sub_json["output_match"]["regex"].as_bool(), Some(false));

    // 2. Regex output match triggers exit code 3.
    let (re_id, _, _) = spawn_session(
        &mut sandbox,
        "re-worker",
        None,
        &[
            "/bin/sh",
            "-c",
            "sleep 0.15; echo 'CHECKPOINT 2/3 ok'; sleep 30",
        ],
    );
    let re_out = sandbox
        .run_wells(
            wells_bin(),
            &[
                "supervise",
                "re-worker",
                "--match-regex",
                r"CHECKPOINT\s+[0-9]+/3",
                "--timeout-ms",
                "5000",
                "--json",
            ],
        )
        .expect("supervise regex match");
    assert_eq!(re_out.status.code(), Some(3));
    let re_json: Value = serde_json::from_slice(&re_out.stdout).expect("re JSON");
    assert_eq!(re_json["status"].as_str(), Some("output_matched"));
    assert_eq!(
        re_json["output_match"]["session_id"].as_str(),
        Some(re_id.as_str())
    );
    assert_eq!(re_json["output_match"]["regex"].as_bool(), Some(true));
    assert!(
        re_json["output_match"]["matched_line"]
            .as_str()
            .unwrap_or("")
            .contains("CHECKPOINT 2/3")
    );

    // 3. Invalid regex rejected cleanly with exit code 1.
    let bad_re = sandbox
        .run_wells(
            wells_bin(),
            &["supervise", "re-worker", "--match-regex", "[invalid"],
        )
        .expect("run invalid regex");
    assert_eq!(bad_re.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_re.stderr).contains("invalid output_match regex"),
        "stderr={}",
        String::from_utf8_lossy(&bad_re.stderr)
    );

    // 4. Child reporting Needs You (Blocked) triggers exit code 2.
    let (blk_id, _, _) = spawn_session(
        &mut sandbox,
        "blk-worker",
        None,
        &["/bin/sh", "-c", "sleep 30"],
    );
    let mut sup_cmd = sandbox.command(wells_bin());
    sup_cmd.args(["supervise", "blk-worker", "--timeout-ms", "5000", "--json"]);
    let sup_handle =
        tokio::task::spawn_blocking(move || sup_cmd.output().expect("run supervise blocked"));

    tokio::time::sleep(Duration::from_millis(120)).await;
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "blk-worker",
                "--state",
                "needs_you",
                "--message",
                "Approve deploy?",
            ],
        )
        .expect("report blocked");

    let blk_out = sup_handle.await.expect("join supervise blocked");
    assert_eq!(
        blk_out.status.code(),
        Some(2),
        "expected exit 2 (needs_you); stdout={} stderr={}",
        String::from_utf8_lossy(&blk_out.stdout),
        String::from_utf8_lossy(&blk_out.stderr)
    );
    let blk_json: Value = serde_json::from_slice(&blk_out.stdout).expect("blocked JSON");
    assert_eq!(blk_json["status"].as_str(), Some("needs_you"));
    assert_eq!(
        blk_json["trigger_session_id"].as_str(),
        Some(blk_id.as_str())
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn supervise_timed_reports_timeout_and_verifiable_interrupts() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    // 1. Stubborn child ignoring SIGTERM: timeout + timed reports + verifiable SIGKILL escalation.
    let (stubborn_id, _, stubborn_pid) = spawn_session(
        &mut sandbox,
        "stubborn",
        None,
        &[
            "/bin/sh",
            "-c",
            "trap '' TERM; printf 'TRAPPED\\n'; sleep 30",
        ],
    );
    wait_for_plain_contains(&sandbox, "stubborn", "TRAPPED").await;

    let timeout_out = sandbox
        .run_wells(
            wells_bin(),
            &[
                "supervise",
                "stubborn",
                "--timeout-ms",
                "420",
                "--report-interval-ms",
                "120",
                "--interrupt-on-timeout",
                "--interrupt-grace-ms",
                "120",
                "--json",
            ],
        )
        .expect("supervise timeout + interrupt");
    assert_eq!(
        timeout_out.status.code(),
        Some(124),
        "expected exit 124 (timed_out); stdout={} stderr={}",
        String::from_utf8_lossy(&timeout_out.stdout),
        String::from_utf8_lossy(&timeout_out.stderr)
    );
    let timeout_json: Value = serde_json::from_slice(&timeout_out.stdout).expect("timeout JSON");
    assert_eq!(timeout_json["status"].as_str(), Some("timed_out"));
    let reports = timeout_json["reports"]
        .as_array()
        .expect("timed reports array");
    assert!(
        reports.len() >= 2,
        "expected >= 2 timed reports, got {}: {timeout_json}",
        reports.len()
    );
    assert_eq!(reports[0]["running_count"].as_u64(), Some(1));

    assert_eq!(timeout_json["interrupt"]["requested"].as_bool(), Some(true));
    assert_eq!(
        timeout_json["interrupt"]["all_terminated"].as_bool(),
        Some(true)
    );
    let int_child = &timeout_json["interrupt"]["children"][0];
    assert_eq!(int_child["session_id"].as_str(), Some(stubborn_id.as_str()));
    assert_eq!(int_child["action"].as_str(), Some("escalated_sigkill"));
    assert_eq!(int_child["verified_terminated"].as_bool(), Some(true));
    assert_eq!(int_child["process_group_alive"].as_bool(), Some(false));
    assert!(
        !is_process_group_alive(stubborn_pid),
        "stubborn process group {stubborn_pid} must be completely dead"
    );

    // 2. SIGINT sent to `wells supervise` cancels & interrupts watched child with exit 130 + proof.
    let (sig_id, _, sig_pid) = spawn_session(
        &mut sandbox,
        "sigint-worker",
        None,
        &["/bin/sh", "-c", "printf 'ALIVE\\n'; sleep 30"],
    );
    wait_for_plain_contains(&sandbox, "sigint-worker", "ALIVE").await;

    let sup_child = sandbox
        .command(wells_bin())
        .args([
            "supervise",
            "sigint-worker",
            "--id",
            "sup-sigint-test",
            "--interrupt-grace-ms",
            "150",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wells supervise");

    // Allow CLI process to connect & register `sup-sigint-test` in daemon.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let cli_pid = sup_child.id() as libc::pid_t;
    // SAFETY: sending SIGINT to our own spawned CLI child process.
    let rc = unsafe { libc::kill(cli_pid, libc::SIGINT) };
    assert_eq!(rc, 0, "failed to send SIGINT to wells supervise");

    let sig_out = tokio::task::spawn_blocking(move || sup_child.wait_with_output())
        .await
        .expect("join wait_with_output")
        .expect("wait_with_output");
    assert_eq!(
        sig_out.status.code(),
        Some(130),
        "expected exit 130 (interrupted); stdout={} stderr={}",
        String::from_utf8_lossy(&sig_out.stdout),
        String::from_utf8_lossy(&sig_out.stderr)
    );
    let sig_json: Value = serde_json::from_slice(&sig_out.stdout).expect("sigint JSON");
    assert_eq!(sig_json["status"].as_str(), Some("interrupted"));
    assert_eq!(sig_json["supervision_id"].as_str(), Some("sup-sigint-test"));
    assert_eq!(sig_json["interrupt"]["requested"].as_bool(), Some(true));
    assert_eq!(
        sig_json["interrupt"]["all_terminated"].as_bool(),
        Some(true)
    );
    assert_eq!(
        sig_json["interrupt"]["children"][0]["session_id"].as_str(),
        Some(sig_id.as_str())
    );
    assert_eq!(
        sig_json["interrupt"]["children"][0]["verified_terminated"].as_bool(),
        Some(true)
    );
    assert!(
        !is_process_group_alive(sig_pid),
        "sigint-worker process group {sig_pid} must be completely dead"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn parent_notification_on_protects_draft_and_refuses_blocked_parent() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let parent_script = write_line_echo_agent(&sandbox, "parent-echo");
    let (parent_id, parent_addr, _) = spawn_session(
        &mut sandbox,
        "parent-lead",
        None,
        &[parent_script.to_str().expect("utf8 path")],
    );
    assert_eq!(parent_addr, "t1");
    wait_for_plain_contains(&sandbox, "parent-lead", "READY").await;

    // Set a long quiet window so notifications stay deferred until the user explicitly clears/submits draft.
    let pn_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "parent-notify",
                "parent-lead",
                "--on",
                "--quiet-ms",
                "5000",
                "--json",
            ],
        )
        .expect("configure parent-notify");
    let pn_json: Value = serde_json::from_slice(&pn_out.stdout).expect("pn JSON");
    assert_eq!(pn_json["enabled"].as_bool(), Some(true));
    assert_eq!(pn_json["quiet_ms"].as_u64(), Some(5000));

    // Attach interactively to parent and start typing a partial draft (no Enter).
    let mut attach = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect attach")
        .session_attach(&SessionAttachParams {
            target: "parent-lead".into(),
            cols: 120,
            rows: 36,
        })
        .await
        .expect("attach parent");
    attach
        .send_input(b"git sta")
        .await
        .expect("send partial draft");
    wait_for_plain_contains(&sandbox, "parent-lead", "git sta").await;

    // Spawn child 1 that reports Blocked (Needs You) and child 2 that exits 0.
    let (_c1, _, _) = spawn_session(
        &mut sandbox,
        "child-ask",
        Some(&parent_id),
        &["/bin/sh", "-c", "sleep 30"],
    );
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "child-ask",
                "--state",
                "needs_you",
                "--message",
                "Approve migration?",
            ],
        )
        .expect("report child blocked");

    let (_c2, _, _) = spawn_session(
        &mut sandbox,
        "child-done",
        Some(&parent_id),
        &["/bin/sh", "-c", "exit 0"],
    );
    sandbox
        .run_wells_ok(
            wells_bin(),
            &["wait", "child-done", "--state", "exited", "--timeout", "4"],
        )
        .expect("wait child-done exit");

    // Continue typing in parent: draft MUST remain completely uncorrupted!
    tokio::time::sleep(Duration::from_millis(120)).await;
    attach.send_input(b"t").await.expect("type extra char");
    wait_for_plain_contains(&sandbox, "parent-lead", "git stat").await;

    let mid_output = read_plain_output(&sandbox, "parent-lead").await;
    assert!(
        !mid_output.contains("<wells from="),
        "parent notifications must NOT corrupt active user draft; output:\n{mid_output}"
    );

    // User clears draft with Ctrl-U -> queued draft-safe notifications flush cleanly!
    attach
        .send_input(&[0x15])
        .await
        .expect("Ctrl-U clear draft");
    wait_for_plain_contains(
        &sandbox,
        "parent-lead",
        r#"GOT:<wells from="t2 child-ask" event="needs_you">Approve migration?</wells>"#,
    )
    .await;
    wait_for_plain_contains(
        &sandbox,
        "parent-lead",
        r#"GOT:<wells from="t3 child-done" event="exited">code=0</wells>"#,
    )
    .await;

    // Now mark the parent itself as Blocked -> child exit MUST NOT auto-confirm / inject into parent!
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "parent-lead",
                "--state",
                "blocked",
                "--message",
                "Confirm parent action?",
            ],
        )
        .expect("report parent blocked");
    let (_c3, _, _) = spawn_session(
        &mut sandbox,
        "child-while-parent-blocked",
        Some(&parent_id),
        &["/bin/sh", "-c", "exit 0"],
    );
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "wait",
                "child-while-parent-blocked",
                "--state",
                "exited",
                "--timeout",
                "4",
            ],
        )
        .expect("wait c3 exit");

    tokio::time::sleep(Duration::from_millis(150)).await;
    let blocked_output = read_plain_output(&sandbox, "parent-lead").await;
    assert!(
        !blocked_output.contains("child-while-parent-blocked"),
        "blocked parent must NOT receive auto-injected child notifications; output:\n{blocked_output}"
    );

    drop(attach);
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn parent_notification_off_injects_zero_bytes_on_child_blocked_and_exit() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let parent_script = write_line_echo_agent(&sandbox, "parent-silent");
    let (parent_id, _, _) = spawn_session(
        &mut sandbox,
        "parent-silent",
        None,
        &[parent_script.to_str().expect("utf8 path")],
    );
    wait_for_plain_contains(&sandbox, "parent-silent", "READY").await;

    // Turn OFF parent notifications.
    let off_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &["parent-notify", "parent-silent", "--off", "--json"],
        )
        .expect("turn off parent notify");
    let off_json: Value = serde_json::from_slice(&off_out.stdout).expect("off JSON");
    assert_eq!(off_json["enabled"].as_bool(), Some(false));

    // Spawn child that transitions to Blocked and then exits.
    let (_c1, _, _) = spawn_session(
        &mut sandbox,
        "silent-child",
        Some(&parent_id),
        &["/bin/sh", "-c", "sleep 30"],
    );
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "silent-child",
                "--state",
                "needs_you",
                "--message",
                "Should stay silent",
            ],
        )
        .expect("report child blocked");
    sandbox
        .run_wells_ok(wells_bin(), &["kill", "silent-child"])
        .expect("kill silent child");
    sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "wait",
                "silent-child",
                "--state",
                "exited",
                "--timeout",
                "4",
            ],
        )
        .expect("wait silent child exit");

    // Send a sentinel line to parent and wait for it to echo so we know all earlier events drained.
    sandbox
        .run_wells_ok(wells_bin(), &["send", "parent-silent", "SENTINEL_ONLY"])
        .expect("send sentinel");
    wait_for_plain_contains(&sandbox, "parent-silent", "GOT:SENTINEL_ONLY").await;

    let final_output = read_plain_output(&sandbox, "parent-silent").await;
    assert!(
        !final_output.contains("<wells from="),
        "parent notifications disabled must inject zero bytes; output:\n{final_output}"
    );
    assert!(
        !final_output.contains("Should stay silent"),
        "parent notifications disabled must inject zero bytes; output:\n{final_output}"
    );

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

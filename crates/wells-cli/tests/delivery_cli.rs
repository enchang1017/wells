use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::Value;
use wells_core::DaemonClient;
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

fn spawn_echo_session(sandbox: &mut TestSandbox, name: &str) -> (String, String) {
    let script = write_line_echo_agent(sandbox, name);
    let out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                name,
                "--json",
                "--",
                script.to_str().expect("utf8 script path"),
            ],
        )
        .expect("spawn echo session");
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
    (sid, addr)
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
async fn deliver_defers_while_user_typing_and_flushes_on_submit() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let (_sid, addr) = spawn_echo_session(&mut sandbox, "draft-worker");
    assert_eq!(addr, "t1");
    wait_for_plain_contains(&sandbox, "t1", "READY").await;

    // Attach interactively and type a partial draft without pressing Enter.
    let mut attach = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect attach")
        .session_attach(&SessionAttachParams {
            target: "t1".into(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("attach to t1");

    attach
        .send_input(b"git sta")
        .await
        .expect("send partial draft");
    wait_for_plain_contains(&sandbox, "t1", "git sta").await;

    // Invoke `wells deliver` concurrently while draft is active.
    let mut deliver_cmd = sandbox.command(wells_bin());
    deliver_cmd.args([
        "deliver",
        "t1",
        "echo AUTO",
        "--quiet-ms",
        "5000",
        "--timeout-ms",
        "4000",
        "--json",
    ]);
    let deliver_handle =
        tokio::task::spawn_blocking(move || deliver_cmd.output().expect("run wells deliver"));

    // Continue typing one more byte so the daemon processes another interactive tick and confirm
    // the automated message has NOT been injected mid-draft.
    tokio::time::sleep(Duration::from_millis(120)).await;
    attach.send_input(b"t").await.expect("send extra char");
    wait_for_plain_contains(&sandbox, "t1", "git stat").await;

    let mid_output = read_plain_output(&sandbox, "t1").await;
    assert!(
        !mid_output.contains("echo AUTO"),
        "automated message must not leak into PTY while user is actively typing; output:\n{mid_output}"
    );
    assert!(!deliver_handle.is_finished());

    // Clear the user's draft with Ctrl-U -> queued delivery must flush immediately!
    attach.send_input(&[0x15]).await.expect("send Ctrl-U");

    let deliver_out = deliver_handle.await.expect("join deliver task");
    assert!(
        deliver_out.status.success(),
        "expected wells deliver exit 0, got {:?}; stderr={}",
        deliver_out.status.code(),
        String::from_utf8_lossy(&deliver_out.stderr)
    );
    let deliver_json: Value =
        serde_json::from_slice(&deliver_out.stdout).expect("valid deliver JSON");
    assert_eq!(deliver_json["status"].as_str(), Some("sent"));
    assert_eq!(
        deliver_json["bytes_written"].as_u64(),
        Some(b"echo AUTO\r".len() as u64)
    );
    assert!(
        deliver_json["waited_ms"].as_u64().unwrap_or(0) > 0,
        "deferred delivery must report waited_ms > 0: {deliver_json}"
    );

    wait_for_plain_contains(&sandbox, "t1", "GOT:echo AUTO").await;

    drop(attach);
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn deliver_times_out_while_bracketed_paste_open_and_recovers_on_disconnect() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let (_sid, addr) = spawn_echo_session(&mut sandbox, "paste-worker");
    assert_eq!(addr, "t1");
    wait_for_plain_contains(&sandbox, "t1", "READY").await;

    let mut attach = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect attach")
        .session_attach(&SessionAttachParams {
            target: "t1".into(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("attach to t1");

    // Open bracketed paste without closing `\x1b[201~`.
    attach
        .send_input(b"\x1b[200~pasting-now")
        .await
        .expect("send open bracketed paste");
    wait_for_plain_contains(&sandbox, "t1", "pasting-now").await;

    // Delivery must time out even when `quiet_ms` is shorter than `timeout_ms` because paste is open.
    let timeout_out = sandbox
        .run_wells(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "NEVER_LEAK",
                "--quiet-ms",
                "40",
                "--timeout-ms",
                "250",
                "--json",
            ],
        )
        .expect("run wells deliver timeout");
    assert_eq!(
        timeout_out.status.code(),
        Some(124),
        "timed_out delivery must exit with code 124; stdout={} stderr={}",
        String::from_utf8_lossy(&timeout_out.stdout),
        String::from_utf8_lossy(&timeout_out.stderr)
    );
    let timeout_json: Value =
        serde_json::from_slice(&timeout_out.stdout).expect("valid timeout JSON");
    assert_eq!(timeout_json["status"].as_str(), Some("timed_out"));
    assert_eq!(timeout_json["bytes_written"].as_u64(), Some(0));

    let after_timeout = read_plain_output(&sandbox, "t1").await;
    assert!(
        !after_timeout.contains("NEVER_LEAK"),
        "zero bytes may leak on timeout; output:\n{after_timeout}"
    );

    // Clear the partial cooked-line buffer before disconnecting mid-paste so the next command runs cleanly.
    attach
        .send_input(&[0x15])
        .await
        .expect("Ctrl-U inside paste");
    // Drop the sole attached client mid-paste -> daemon must clear wedged `in_bracketed_paste`!
    drop(attach);

    let recovered = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "AFTER_DISCONNECT",
                "--quiet-ms",
                "60",
                "--timeout-ms",
                "2000",
                "--json",
            ],
        )
        .expect("deliver after mid-paste disconnect");
    let recovered_json: Value = serde_json::from_slice(&recovered.stdout).expect("recovered JSON");
    assert_eq!(recovered_json["status"].as_str(), Some("sent"));
    wait_for_plain_contains(&sandbox, "t1", "GOT:AFTER_DISCONNECT").await;

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn deliver_refuses_blocked_session_without_auto_confirm() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let (sid, addr) = spawn_echo_session(&mut sandbox, "blocked-worker");
    assert_eq!(addr, "t1");
    wait_for_plain_contains(&sandbox, "t1", "READY").await;

    // Mark the session as `needs_you` (`blocked`).
    let rep = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "report",
                "--target",
                "t1",
                "--state",
                "needs_you",
                "--message",
                "Approve dangerous operation?",
                "--choice",
                "y",
                "--choice",
                "n",
                "--json",
            ],
        )
        .expect("report needs_you");
    let rep_json: Value = serde_json::from_slice(&rep.stdout).expect("report JSON");
    assert_eq!(rep_json["status"]["state"].as_str(), Some("blocked"));

    // Automated `wells deliver` must refuse without writing a single byte.
    let refused = sandbox
        .run_wells(wells_bin(), &["deliver", "t1", "y", "--json"])
        .expect("run wells deliver on blocked session");
    assert!(
        !refused.status.success(),
        "blocked_refused must exit non-zero"
    );
    let refused_json: Value =
        serde_json::from_slice(&refused.stdout).expect("blocked_refused JSON");
    assert_eq!(refused_json["status"].as_str(), Some("blocked_refused"));
    assert_eq!(refused_json["bytes_written"].as_u64(), Some(0));
    assert!(
        refused_json["reason"]
            .as_str()
            .is_some_and(|r| r.contains("blocked")),
        "reason should explain blocked refusal: {refused_json}"
    );

    // Verify session remains blocked and zero bytes were written to PTY.
    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect client");
    let info = client.session_get(&sid).await.expect("session.get");
    assert_eq!(
        info.session.status.state,
        wells_protocol::AgentState::Blocked
    );
    let output = read_plain_output(&sandbox, "t1").await;
    assert!(
        !output.contains("GOT:y"),
        "blocked session must not receive automated confirmation; output:\n{output}"
    );

    // Explicit human reply via `wells reply` still unblocks and delivers cleanly.
    let reply_out = sandbox
        .run_wells_ok(wells_bin(), &["reply", "t1", "y", "--json"])
        .expect("explicit human reply");
    let reply_json: Value = serde_json::from_slice(&reply_out.stdout).expect("reply JSON");
    assert_eq!(reply_json["status"]["state"].as_str(), Some("working"));
    wait_for_plain_contains(&sandbox, "t1", "GOT:y").await;

    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[tokio::test]
async fn deliver_concurrent_queue_idempotency_and_cancel_with_zero_leaks() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("start daemon");

    let (_sid, addr) = spawn_echo_session(&mut sandbox, "queue-worker");
    assert_eq!(addr, "t1");
    wait_for_plain_contains(&sandbox, "t1", "READY").await;

    let mut attach = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect attach")
        .session_attach(&SessionAttachParams {
            target: "t1".into(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("attach to t1");

    // Start typing a draft so non-blocking deliveries queue up cleanly.
    attach.send_input(b"draft ").await.expect("send draft");
    wait_for_plain_contains(&sandbox, "t1", "draft ").await;

    // 1. Queue non-blocking delivery with idempotency key `k1`.
    let q1 = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "FIRST_CANCELLED",
                "--timeout-ms",
                "0",
                "--quiet-ms",
                "5000",
                "--idempotency-key",
                "k1",
                "--json",
            ],
        )
        .expect("queue k1");
    let q1_json: Value = serde_json::from_slice(&q1.stdout).expect("q1 JSON");
    assert_eq!(q1_json["status"].as_str(), Some("queued"));
    assert_eq!(q1_json["bytes_written"].as_u64(), Some(0));
    assert_eq!(q1_json["queued_depth"].as_u64(), Some(1));
    let id1 = q1_json["delivery_id"]
        .as_str()
        .expect("delivery_id")
        .to_owned();

    // 2. Duplicate `--idempotency-key k1` (via `local:t1`) is ignored immediately.
    let dup = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "local:t1",
                "FIRST_CANCELLED",
                "--timeout-ms",
                "0",
                "--quiet-ms",
                "5000",
                "--idempotency-key",
                "k1",
                "--json",
            ],
        )
        .expect("duplicate k1");
    let dup_json: Value = serde_json::from_slice(&dup.stdout).expect("dup JSON");
    assert_eq!(dup_json["status"].as_str(), Some("duplicate_ignored"));
    assert_eq!(dup_json["bytes_written"].as_u64(), Some(0));

    // 3. Queue two more distinct messages (`k2` and `k3`).
    let q2 = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "SECOND_FIFO",
                "--timeout-ms",
                "0",
                "--quiet-ms",
                "5000",
                "--idempotency-key",
                "k2",
                "--json",
            ],
        )
        .expect("queue k2");
    let q2_json: Value = serde_json::from_slice(&q2.stdout).expect("q2 JSON");
    assert_eq!(q2_json["status"].as_str(), Some("queued"));
    assert_eq!(q2_json["queued_depth"].as_u64(), Some(2));

    let q3 = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "THIRD_FIFO",
                "--timeout-ms",
                "0",
                "--quiet-ms",
                "5000",
                "--idempotency-key",
                "k3",
                "--json",
            ],
        )
        .expect("queue k3");
    let q3_json: Value = serde_json::from_slice(&q3.stdout).expect("q3 JSON");
    assert_eq!(q3_json["status"].as_str(), Some("queued"));
    assert_eq!(q3_json["queued_depth"].as_u64(), Some(3));

    // 4. Cancel ONLY `id1` via `wells deliver-cancel`.
    let cancel_out = sandbox
        .run_wells_ok(
            wells_bin(),
            &["deliver-cancel", "t1", "--delivery-id", &id1, "--json"],
        )
        .expect("deliver-cancel id1");
    let cancel_json: Value = serde_json::from_slice(&cancel_out.stdout).expect("cancel JSON");
    assert_eq!(cancel_json["cancelled"].as_u64(), Some(1));

    // 5. Clear draft with Ctrl-U -> `SECOND_FIFO` and `THIRD_FIFO` flush in strict FIFO order,
    //    and `FIRST_CANCELLED` never arrives.
    attach.send_input(&[0x15]).await.expect("send Ctrl-U");
    wait_for_plain_contains(&sandbox, "t1", "GOT:THIRD_FIFO").await;

    let final_output = read_plain_output(&sandbox, "t1").await;
    assert!(
        !final_output.contains("FIRST_CANCELLED"),
        "cancelled delivery must never be written; output:\n{final_output}"
    );
    let pos_second = final_output
        .find("GOT:SECOND_FIFO")
        .expect("SECOND_FIFO must arrive");
    let pos_third = final_output
        .find("GOT:THIRD_FIFO")
        .expect("THIRD_FIFO must arrive");
    assert!(
        pos_second < pos_third,
        "queued deliveries must preserve strict FIFO order; output:\n{final_output}"
    );

    // 6. Post-delivery duplicate of `k2` is also ignored cleanly.
    let dup_after = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "deliver",
                "t1",
                "SECOND_FIFO",
                "--idempotency-key",
                "k2",
                "--json",
            ],
        )
        .expect("post-delivery duplicate k2");
    let dup_after_json: Value = serde_json::from_slice(&dup_after.stdout).expect("dup_after JSON");
    assert_eq!(dup_after_json["status"].as_str(), Some("duplicate_ignored"));
    assert_eq!(dup_after_json["bytes_written"].as_u64(), Some(0));

    drop(attach);
    sandbox.stop_wells_daemon(wells_bin()).expect("stop daemon");
    sandbox.assert_no_leaks().expect("zero leaks");
}

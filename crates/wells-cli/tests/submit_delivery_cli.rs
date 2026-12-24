use std::time::Duration;

use serde_json::Value;
use wells_core::DaemonClient;
use wells_protocol::SessionReadParams;
use wells_test_harness::{MockAgentFactory, TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn spawn(sandbox: &mut TestSandbox, name: &str, extra: &[&str], command: &[&str]) {
    let mut args = vec!["run", "--bg", "--name", name, "--json"];
    args.extend_from_slice(extra);
    args.push("--");
    args.extend_from_slice(command);
    let out = sandbox
        .run_wells_ok(wells_bin(), &args)
        .expect("spawn session");
    let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    let pid = json["session"]["process"]["pid"].as_u64().expect("pid") as u32;
    sandbox.track_pgid(pid);
}

fn spawn_paste_agent(sandbox: &mut TestSandbox, name: &str, extra: &[&str], bracketed: bool) {
    let script = MockAgentFactory::new(sandbox.bin_dir())
        .write_paste_detecting_agent(&format!("{name}-agent"))
        .expect("write paste agent");
    let script = script.to_str().expect("utf8 path").to_owned();
    let mut command = vec![script.as_str()];
    if bracketed {
        command.push("--bracketed");
    }
    spawn(sandbox, name, extra, &command);
}

async fn screen(sandbox: &TestSandbox, target: &str) -> Option<String> {
    let mut client = DaemonClient::connect(sandbox.socket_path()).await.ok()?;
    let read = client
        .session_read(&SessionReadParams {
            target: target.to_owned(),
            lines: None,
            raw: false,
        })
        .await
        .ok()?;
    Some(read.content)
}

async fn wait_for_screen(sandbox: &TestSandbox, target: &str, needle: &str) -> String {
    wait_until(
        Duration::from_secs(6),
        Duration::from_millis(25),
        &format!("{target} screen contains {needle:?}"),
        || async { screen(sandbox, target).await.filter(|c| c.contains(needle)) },
    )
    .await
    .expect("screen reached expected text")
}

fn run_ok(sandbox: &TestSandbox, args: &[&str]) {
    sandbox
        .run_wells_ok(wells_bin(), args)
        .expect("wells command");
}

#[tokio::test]
async fn send_and_deliver_submit_into_paste_detecting_agent_exactly_once() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    spawn_paste_agent(&mut sandbox, "plain", &[], false);
    spawn_paste_agent(&mut sandbox, "framed", &[], true);
    wait_for_screen(&sandbox, "plain", "READY").await;
    wait_for_screen(&sandbox, "framed", "READY").await;

    run_ok(&sandbox, &["send", "plain", "hello from send"]);
    run_ok(
        &sandbox,
        &["deliver", "plain", "hello from deliver", "--json"],
    );
    run_ok(&sandbox, &["send", "framed", "bracketed hello"]);

    let plain = wait_for_screen(&sandbox, "plain", "SUBMITTED:hello from deliver").await;
    assert_eq!(plain.matches("SUBMITTED:hello from send").count(), 1);
    assert_eq!(plain.matches("SUBMITTED:").count(), 2, "{plain}");
    assert!(!plain.contains("[paste]"), "{plain}");

    let framed = wait_for_screen(&sandbox, "framed", "SUBMITTED:bracketed hello").await;
    assert_eq!(framed.matches("SUBMITTED:").count(), 1, "{framed}");
}

#[tokio::test]
async fn send_to_plain_shell_runs_one_command_once() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    spawn(&mut sandbox, "shell", &[], &["/bin/sh"]);
    wait_for_screen(&sandbox, "shell", "$").await;

    run_ok(&sandbox, &["send", "shell", "echo RUN_$((40+2))"]);
    run_ok(&sandbox, &["send", "shell", "echo DONE_MARK"]);
    let content = wait_for_screen(&sandbox, "shell", "\nDONE_MARK").await;
    assert_eq!(content.matches("RUN_42").count(), 1, "{content}");
}

#[tokio::test]
async fn child_done_report_is_submitted_into_parent_conversation() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    spawn_paste_agent(&mut sandbox, "lead", &[], false);
    wait_for_screen(&sandbox, "lead", "READY").await;
    spawn(&mut sandbox, "worker", &["--parent", "lead"], &["/bin/cat"]);

    run_ok(
        &sandbox,
        &[
            "report",
            "--target",
            "worker",
            "--state",
            "done",
            "--message",
            "all green",
        ],
    );

    let lead = wait_for_screen(&sandbox, "lead", "SUBMITTED:<wells from=\"t2 worker\"").await;
    assert!(
        lead.contains(r#"SUBMITTED:<wells from="t2 worker" event="done">all green</wells>"#),
        "{lead}"
    );
    assert_eq!(lead.matches("SUBMITTED:").count(), 1, "{lead}");
    assert!(!lead.contains("[paste]"), "{lead}");
}

#[tokio::test]
async fn quick_reply_submits_long_text_once_into_paste_detecting_agent() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    spawn_paste_agent(&mut sandbox, "asker", &[], false);
    wait_for_screen(&sandbox, "asker", "READY").await;

    run_ok(
        &sandbox,
        &[
            "reply",
            "asker",
            "apply the migration, then rerun the tests",
        ],
    );

    let content = wait_for_screen(
        &sandbox,
        "asker",
        "SUBMITTED:apply the migration, then rerun the tests",
    )
    .await;
    assert_eq!(content.matches("SUBMITTED:").count(), 1, "{content}");
    assert!(!content.contains("[paste]"), "{content}");
}

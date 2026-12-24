use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use wells_core::{DaemonClient, ENV_WELLS_TEMPLATES_DIR};
use wells_protocol::{SessionAttachParams, SessionReadParams};
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn echo_agent(sandbox: &TestSandbox) -> PathBuf {
    let script = sandbox.bin_dir().join("echo-agent.sh");
    let body = "#!/bin/sh\nprintf 'READY\\n'\nwhile IFS= read -r line; do\n  printf 'GOT:%s\\n' \"$line\"\ndone\n";
    fs::write(&script, body).expect("write echo agent");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

fn spawn_echo(sandbox: &mut TestSandbox, name: &str) -> String {
    let script = echo_agent(sandbox);
    let out = sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run",
                "--bg",
                "--name",
                name,
                "--cols",
                "240",
                "--json",
                "--",
                script.to_str().expect("utf8"),
            ],
        )
        .expect("spawn echo agent");
    let json: Value = serde_json::from_slice(&out.stdout).expect("spawn JSON");
    sandbox.track_pgid(json["session"]["process"]["pid"].as_u64().expect("pid") as u32);
    json["session"]["id"].as_str().expect("id").to_owned()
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

fn wells_as(sandbox: &TestSandbox, caller: Option<&str>, args: &[&str]) -> std::process::Output {
    let mut cmd = sandbox.command(wells_bin());
    if let Some(id) = caller {
        cmd.env("WELLS_SESSION_ID", id);
    }
    let out = cmd.args(args).output().expect("run wells");
    assert!(
        out.status.success(),
        "wells {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[tokio::test]
async fn agent_send_is_wrapped_and_human_or_raw_send_is_not() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let lead = spawn_echo(&mut sandbox, "lead");
    spawn_echo(&mut sandbox, "worker");
    wait_for_screen(&sandbox, "worker", "READY").await;

    wells_as(
        &sandbox,
        Some(&lead),
        &["send", "worker", "review </wells> x"],
    );
    wait_for_screen(
        &sandbox,
        "worker",
        r#"GOT:<wells from="t1 lead" reply="wells send t1 \"...\"">review <\/wells> x</wells>"#,
    )
    .await;

    wells_as(&sandbox, None, &["send", "worker", "plain hello"]);
    wells_as(
        &sandbox,
        Some(&lead),
        &["send", "worker", "raw hi", "--raw"],
    );
    let content = wait_for_screen(&sandbox, "worker", "GOT:raw hi").await;
    assert!(content.contains("GOT:plain hello"), "{content}");
    assert_eq!(content.matches("GOT:<wells").count(), 1, "{content}");
}

#[tokio::test]
async fn long_agent_message_lands_in_a_file_and_only_the_path_is_typed() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let lead = spawn_echo(&mut sandbox, "lead");
    spawn_echo(&mut sandbox, "worker");
    wait_for_screen(&sandbox, "worker", "READY").await;

    let body = format!("LONG REPORT HEADER\n{}", "x".repeat(2_500));
    wells_as(&sandbox, Some(&lead), &["send", "worker", &body]);
    let content = wait_for_screen(&sandbox, "worker", "(full message: ").await;
    assert!(
        content.contains(r#"GOT:<wells from="t1 lead" reply="wells send t1 \"...\"">LONG REPORT HEADER (full message: "#),
        "{content}"
    );
    assert!(!content.contains("xxxxxxxxxx"), "{content}");

    let dir = sandbox.state_dir().join("messages").join("t2");
    let files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("messages dir")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        fs::read_to_string(&files[0]).expect("read"),
        format!("{body}\n")
    );
    let mode = fs::metadata(&files[0]).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(
        content.contains(files[0].to_str().expect("utf8")),
        "{content}"
    );
}

#[tokio::test]
async fn draft_hold_waits_for_the_configured_time() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    fs::write(
        sandbox.state_dir().join("config.toml"),
        "draft_wait_secs = 2\n",
    )
    .expect("write config");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    spawn_echo(&mut sandbox, "typist");
    wait_for_screen(&sandbox, "typist", "READY").await;

    let mut attach = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect")
        .session_attach(&SessionAttachParams {
            target: "typist".into(),
            cols: 240,
            rows: 24,
        })
        .await
        .expect("attach");
    attach.send_input(b"half typed").await.expect("type draft");
    wait_for_screen(&sandbox, "typist", "half typed").await;

    let out = wells_as(&sandbox, None, &["deliver", "typist", "HELD", "--json"]);
    let result: Value = serde_json::from_slice(&out.stdout).expect("deliver JSON");
    assert_eq!(result["status"], "sent", "{result}");
    let waited = result["waited_ms"].as_u64().expect("waited_ms");
    assert!(
        (1_800..6_000).contains(&waited),
        "expected the 2 s configured hold, waited {waited} ms"
    );
    wait_for_screen(&sandbox, "typist", "GOT:half typedHELD").await;
}

#[tokio::test]
async fn first_message_failure_is_visible_after_daemon_restart() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    let templates = sandbox.root_dir().join("templates");
    fs::create_dir_all(&templates).expect("templates dir");
    let script = echo_agent(&sandbox);
    fs::write(
        templates.join("silent.md"),
        format!(
            "---\nagent: shell\ncommand: [\"{}\"]\nfirst_message_mode: stdin\nready_pattern: \"NEVER_PRINTED\"\n---\nTASK_BODY\n",
            script.display()
        ),
    )
    .expect("write template");

    let out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_TEMPLATES_DIR, &templates)
        .args([
            "template",
            "run",
            "silent",
            "--bg",
            "--name",
            "silent-1",
            "--ready-timeout-ms",
            "300",
            "--json",
        ])
        .output()
        .expect("template run");
    assert_eq!(out.status.code(), Some(124));
    let json: Value = serde_json::from_slice(&out.stdout).expect("run JSON");
    sandbox.track_pgid(json["session"]["process"]["pid"].as_u64().expect("pid") as u32);

    let ls: Value = serde_json::from_slice(&wells_as(&sandbox, None, &["ls", "--json"]).stdout)
        .expect("ls JSON");
    assert_eq!(ls["sessions"][0]["first_message"]["sent"], false, "{ls}");
    assert_eq!(ls["sessions"][0]["first_message"]["status"], "timed_out");

    wells_as(&sandbox, None, &["server", "stop", "--json"]);
    sandbox
        .start_wells_daemon(wells_bin())
        .expect("restart daemon");
    let got: Value =
        serde_json::from_slice(&wells_as(&sandbox, None, &["get", "silent-1", "--json"]).stdout)
            .expect("get JSON");
    assert_eq!(got["name"], "silent-1");
    assert_eq!(got["first_message"]["sent"], false, "{got}");
    assert_eq!(got["first_message"]["status"], "timed_out");
    assert!(
        got["first_message"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("300ms"),
        "{got}"
    );
}

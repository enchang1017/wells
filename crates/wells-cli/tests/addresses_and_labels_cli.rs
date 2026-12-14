use std::collections::HashMap;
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
        .args(["server", "stop", "--force", "--json"])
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

fn run_json(sandbox: &TestSandbox, args: &[&str]) -> Value {
    let out = sandbox
        .command(wells_bin())
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("run wells {args:?} failed to spawn: {err}"));
    assert!(
        out.status.success(),
        "wells {args:?} failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "wells {args:?} returned invalid JSON ({err}): stdout={}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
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

#[tokio::test]
async fn monotonic_short_addresses_and_labels_crud_filter_persist_across_restart() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("echo.sh")
        .expect("write interactive echo script");
    let echo_path = echo_script.to_string_lossy().into_owned();

    // 1. Spawn 2 sessions with initial labels -> assigned monotonic t1 and t2.
    let s1 = run_json(
        &sandbox,
        &[
            "run",
            "--bg",
            "--name",
            "alpha",
            "--label",
            "role=worker",
            "--label",
            "env=dev",
            "--json",
            "--",
            "/bin/sh",
            &echo_path,
        ],
    );
    assert_eq!(s1["session"]["address"].as_str(), Some("t1"));
    assert_eq!(s1["session"]["labels"]["role"].as_str(), Some("worker"));
    assert_eq!(s1["session"]["labels"]["env"].as_str(), Some("dev"));
    let pid1 = s1["session"]["process"]["pid"].as_u64().expect("pid1") as u32;
    sandbox.track_pgid(pid1);

    let s2 = run_json(
        &sandbox,
        &[
            "run",
            "--bg",
            "--name",
            "beta",
            "--label",
            "role=worker",
            "--label",
            "env=dev",
            "--json",
            "--",
            "/bin/sh",
            &echo_path,
        ],
    );
    assert_eq!(s2["session"]["address"].as_str(), Some("t2"));
    assert_eq!(s2["session"]["labels"]["role"].as_str(), Some("worker"));
    assert_eq!(s2["session"]["labels"]["env"].as_str(), Some("dev"));
    let pid2 = s2["session"]["process"]["pid"].as_u64().expect("pid2") as u32;
    sandbox.track_pgid(pid2);

    // Wait for both sessions to print READY before interacting.
    for addr in ["t1", "t2"] {
        wait_for_plain(&sandbox, addr, "READY").await;
    }

    // 2. Exit t1 via `wells send t1 quit`, wait for exited, then remove t1.
    let _ = run_json(&sandbox, &["send", "t1", "quit", "--json"]);
    let wait1 = run_json(
        &sandbox,
        &[
            "wait",
            "t1",
            "--state",
            "exited",
            "--timeout",
            "3",
            "--json",
        ],
    );
    assert_eq!(wait1["matched"].as_str(), Some("exited"));

    // Sending to exited t1 MUST fail cleanly with session already exited.
    let send_exited = sandbox
        .command(wells_bin())
        .args(["send", "t1", "should-fail"])
        .output()
        .expect("wells send to exited t1");
    assert!(
        !send_exited.status.success(),
        "wells send to exited t1 must fail"
    );
    let send_exited_stderr = String::from_utf8_lossy(&send_exited.stderr);
    assert!(
        send_exited_stderr.contains("already exited"),
        "expected already exited error, got: {send_exited_stderr}"
    );

    let rm1 = run_json(&sandbox, &["rm", "t1", "--json"]);
    assert_eq!(rm1["removed"].as_bool(), Some(true));

    // 3. Spawn a 3rd session -> MUST receive t3 (never reuses exited/removed t1!).
    let s3 = run_json(
        &sandbox,
        &[
            "run",
            "--bg",
            "--name",
            "gamma",
            "--label",
            "role=lead",
            "--json",
            "--",
            "/bin/sh",
            &echo_path,
        ],
    );
    assert_eq!(s3["session"]["address"].as_str(), Some("t3"));
    let pid3 = s3["session"]["process"]["pid"].as_u64().expect("pid3") as u32;
    sandbox.track_pgid(pid3);

    // Verify human `wells ls` table displays the ADDR column (`t2`, `t3`).
    let ls_human = sandbox
        .command(wells_bin())
        .args(["ls"])
        .output()
        .expect("run wells ls");
    assert!(ls_human.status.success());
    let ls_table = String::from_utf8_lossy(&ls_human.stdout);
    let header = ls_table.lines().next().expect("ls header");
    assert!(header.contains("ADDR"), "ls header missing ADDR: {header}");
    assert!(ls_table.contains("t2"), "ls table missing t2: {ls_table}");
    assert!(ls_table.contains("t3"), "ls table missing t3: {ls_table}");

    // 4. `wells label t2 --set stage=qa --rm env --json` and filter with `wells ls --label`.
    let lbl = run_json(
        &sandbox,
        &["label", "t2", "--set", "stage=qa", "--rm", "env", "--json"],
    );
    assert_eq!(lbl["address"].as_str(), Some("t2"));
    assert_eq!(lbl["labels"]["stage"].as_str(), Some("qa"));
    assert_eq!(lbl["labels"]["role"].as_str(), Some("worker"));
    assert!(lbl["labels"].get("env").is_none());

    // Positional style with `local:t2` also works seamlessly.
    let lbl2 = run_json(
        &sandbox,
        &["label", "local:t2", "set", "tier=gold", "--json"],
    );
    assert_eq!(lbl2["labels"]["tier"].as_str(), Some("gold"));

    // Filter by exact `stage=qa` -> only t2 matches.
    let filtered_eq = run_json(&sandbox, &["ls", "--label", "stage=qa", "--json"]);
    let eq_sessions = filtered_eq["sessions"].as_array().expect("sessions array");
    assert_eq!(eq_sessions.len(), 1);
    assert_eq!(eq_sessions[0]["address"].as_str(), Some("t2"));

    // Filter by key-only existence `--label tier` -> only t2 matches.
    let filtered_exists = run_json(&sandbox, &["ls", "--label", "tier", "--json"]);
    let exists_sessions = filtered_exists["sessions"]
        .as_array()
        .expect("sessions array");
    assert_eq!(exists_sessions.len(), 1);
    assert_eq!(exists_sessions[0]["address"].as_str(), Some("t2"));

    // Multi-label AND filter (`--label role=worker --label stage=qa`) -> only t2 matches.
    let filtered_and = run_json(
        &sandbox,
        &[
            "ls",
            "--label",
            "role=worker",
            "--label",
            "stage=qa",
            "--json",
        ],
    );
    assert_eq!(
        filtered_and["sessions"].as_array().expect("sessions").len(),
        1
    );

    // 5. `wells send t2` / `wells send local:t2` / `wells read t2` / `wells read local:t2`.
    let _ = run_json(&sandbox, &["send", "t2", "hello-short-addr", "--json"]);
    wait_for_plain(&sandbox, "t2", "ECHO:hello-short-addr").await;

    let _ = run_json(
        &sandbox,
        &["send", "local:t2", "hello-local-qual", "--json"],
    );
    wait_for_plain(&sandbox, "local:t2", "ECHO:hello-local-qual").await;

    // `wells logs t2 --json` and `wells logs local:t1 --json` reflect persisted address & labels.
    let log_t2 = run_json(&sandbox, &["logs", "t2", "--json"]);
    assert_eq!(log_t2["address"].as_str(), Some("t2"));
    assert_eq!(log_t2["labels"]["stage"].as_str(), Some("qa"));
    assert_eq!(log_t2["labels"]["tier"].as_str(), Some("gold"));
    assert!(log_t2["labels"].get("env").is_none());

    let log_t1 = run_json(&sandbox, &["logs", "local:t1", "--json"]);
    assert_eq!(log_t1["address"].as_str(), Some("t1"));

    // 6. Restart daemon and confirm monotonic counter seeds from persisted max (`t3` -> `t4`).
    stop_daemon_and_assert_clean(&mut sandbox);
    start_daemon_and_track(&mut sandbox);

    let s4 = run_json(
        &sandbox,
        &[
            "run", "--bg", "--name", "delta", "--json", "--", "/bin/sh", &echo_path,
        ],
    );
    assert_eq!(
        s4["session"]["address"].as_str(),
        Some("t4"),
        "restarted daemon must never reuse t1..t3"
    );
    let pid4 = s4["session"]["process"]["pid"].as_u64().expect("pid4") as u32;
    sandbox.track_pgid(pid4);

    stop_daemon_and_assert_clean(&mut sandbox);
}

#[tokio::test]
async fn ambiguous_id_prefix_fails_without_writing_to_any_pty() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    start_daemon_and_track(&mut sandbox);

    let echo_script = sandbox
        .mock_agents()
        .write_interactive_echo("ambig-echo.sh")
        .expect("write interactive echo script");
    let echo_path = echo_script.to_string_lossy().into_owned();

    // Spawn sessions until two share the same 1-char hex ID prefix (guaranteed <= 17 by
    // pigeonhole principle over 16 hex digits; ~4-5 on average).
    #[derive(Clone)]
    struct SpawnedRef {
        id: String,
        addr: String,
    }
    let mut by_first_char: HashMap<char, SpawnedRef> = HashMap::new();
    let mut colliding_pair: Option<(char, SpawnedRef, SpawnedRef)> = None;

    for idx in 0..17 {
        let spawned = run_json(
            &sandbox,
            &[
                "run",
                "--bg",
                "--name",
                &format!("p-{idx}"),
                "--json",
                "--",
                "/bin/sh",
                &echo_path,
            ],
        );
        let id = spawned["session"]["id"]
            .as_str()
            .expect("session id")
            .to_owned();
        let addr = spawned["session"]["address"]
            .as_str()
            .expect("session address")
            .to_owned();
        let pid = spawned["session"]["process"]["pid"].as_u64().expect("pid") as u32;
        sandbox.track_pgid(pid);

        let first = id.chars().next().expect("non-empty id");
        let current = SpawnedRef { id, addr };
        if let Some(prev) = by_first_char.get(&first) {
            colliding_pair = Some((first, prev.clone(), current));
            break;
        }
        by_first_char.insert(first, current);
    }

    let (
        shared_char,
        SpawnedRef {
            id: id_a,
            addr: addr_a,
        },
        SpawnedRef {
            id: id_b,
            addr: addr_b,
        },
    ) = colliding_pair.expect("pigeonhole guarantees a shared 1-hex-char prefix within 17 spawns");

    for addr in [&addr_a, &addr_b] {
        wait_for_plain(&sandbox, addr, "READY").await;
    }

    // Attempt `wells send <shared_char> SHOULD_NOT_DELIVER`: MUST fail with ambiguous error.
    let prefix = shared_char.to_string();
    let ambig_out = sandbox
        .command(wells_bin())
        .args(["send", &prefix, "SHOULD_NOT_DELIVER"])
        .output()
        .expect("run wells send with ambiguous prefix");
    assert!(
        !ambig_out.status.success(),
        "ambiguous prefix send must fail"
    );
    let stderr = String::from_utf8_lossy(&ambig_out.stderr);
    assert!(
        stderr.contains("ambiguous"),
        "expected ambiguous target error, got: {stderr}"
    );
    assert!(
        stderr.contains(&id_a) && stderr.contains(&id_b),
        "ambiguous error must list colliding candidates ({id_a}, {id_b}), got: {stderr}"
    );

    // Send a unique sentinel to each colliding session by its exact short address and verify
    // neither PTY ever received `SHOULD_NOT_DELIVER`.
    let _ = run_json(&sandbox, &["send", &addr_a, "SENTINEL_A", "--json"]);
    let _ = run_json(&sandbox, &["send", &addr_b, "SENTINEL_B", "--json"]);

    wait_for_plain(&sandbox, &addr_a, "ECHO:SENTINEL_A").await;
    wait_for_plain(&sandbox, &addr_b, "ECHO:SENTINEL_B").await;

    let out_a = read_plain(&sandbox, &addr_a);
    let out_b = read_plain(&sandbox, &addr_b);
    assert!(
        !out_a.contains("SHOULD_NOT_DELIVER"),
        "ambiguous send leaked into session A: {out_a}"
    );
    assert!(
        !out_b.contains("SHOULD_NOT_DELIVER"),
        "ambiguous send leaked into session B: {out_b}"
    );

    stop_daemon_and_assert_clean(&mut sandbox);
}

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::{DaemonClient, ENV_WELLS_AGENTS_CONFIG};
use wells_protocol::SessionAttachParams;
use wells_test_harness::{TestSandbox, wait_until};

const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(25);
const OWNER: &str = "friday";
const AGENT: &str = "mock-worker";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Fixture {
    sandbox: TestSandbox,
    root: PathBuf,
}

impl Fixture {
    fn start(config: &str) -> Self {
        let mut sandbox = TestSandbox::new().expect("sandbox");
        fs::write(sandbox.state_dir().join("config.toml"), config).expect("config");
        let worker = sandbox
            .mock_agents()
            .write_collab_replier("mock-worker", Path::new(wells_bin()))
            .expect("worker");
        let adapters = json!({ "adapters": [{ "kind": AGENT, "cli_binary": worker }] });
        fs::write(agents_config(&sandbox), adapters.to_string()).expect("agents.json");
        let root = sandbox.root_dir().join("work");
        fs::create_dir(&root).expect("root");
        start_daemon(&mut sandbox);
        let fixture = Self { sandbox, root };
        let dir = fixture.root_arg();
        fixture.json(&["collab", "register", OWNER, "--root", &dir, "--json"]);
        fixture
    }

    fn root_arg(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.sandbox
            .run_wells(wells_bin(), args)
            .expect("run wells")
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.sandbox.run_wells_ok(wells_bin(), args).expect("wells");
        serde_json::from_slice(&out.stdout).expect("JSON output")
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} should be refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn dispatch(&mut self, name: &str) -> String {
        let dir = self.root_arg();
        let task = self.json(&[
            "collab", "dispatch", "--as", OWNER, "--name", name, "--cwd", &dir, "--agent", AGENT,
            "--json",
        ]);
        self.track(name);
        task["task_id"].as_str().expect("task id").to_owned()
    }

    fn track(&mut self, name: &str) {
        let info = self.json(&["get", name, "--json"]);
        let pid = info["process"]["pid"].as_u64().expect("pid");
        self.sandbox.track_pgid(u32::try_from(pid).expect("pid"));
    }

    fn send(&self, task: &str, text: &str) -> Value {
        self.json(&["collab", "send", "--as", OWNER, task, text, "--json"])
    }

    fn events(&self, since: &str) -> Value {
        self.json(&[
            "collab", "events", "--as", OWNER, "--since", since, "--limit", "200", "--json",
        ])
    }
}

fn agents_config(sandbox: &TestSandbox) -> PathBuf {
    sandbox.root_dir().join("agents.json")
}

fn start_daemon(sandbox: &mut TestSandbox) {
    let out = sandbox
        .command(wells_bin())
        .env(ENV_WELLS_AGENTS_CONFIG, agents_config(sandbox))
        .args(["server", "start", "--json"])
        .output()
        .expect("start daemon");
    assert!(out.status.success(), "{out:?}");
    let status: Value = serde_json::from_slice(&out.stdout).expect("status");
    let pid = status["pid"].as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid"));
}

impl Fixture {
    fn screen(&self, name: &str) -> String {
        let out = self.run(&["read", name]);
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    async fn wait_for_screen(&self, name: &str, needle: &str) -> String {
        wait_until(WAIT, POLL, &format!("{name} shows {needle:?}"), || async {
            Some(self.screen(name)).filter(|text| unwrapped(text).contains(needle))
        })
        .await
        .map(|text| unwrapped(&text))
        .expect("screen text")
    }

    async fn wait_for_event(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        wait_until(WAIT, POLL, what, || async {
            let batch = self.events("0");
            let events = batch["events"].as_array().expect("events");
            events.iter().find(|event| matches(event)).cloned()
        })
        .await
        .expect("event")
    }

    fn message_state(&self, task: &str, msg_id: &str) -> Value {
        let task = self.json(&["collab", "task", "--as", OWNER, task, "--json"]);
        let messages = task["messages"].as_array().expect("messages");
        messages
            .iter()
            .find(|message| message["msg_id"] == msg_id)
            .expect("message")["state"]
            .clone()
    }

    fn session_count(&self) -> usize {
        let listed = self.json(&["ls", "--json"]);
        listed["sessions"].as_array().expect("sessions").len()
    }
}

fn unwrapped(screen: &str) -> String {
    screen.replace('\n', "")
}

fn is_status(event: &Value, state: &str) -> bool {
    event["type"] == "status" && event["data"]["state"] == state
}

fn restart_daemon(fixture: &mut Fixture, while_stopped: impl FnOnce(&Path)) {
    fixture.json(&["server", "stop", "--json"]);
    let log = fixture
        .sandbox
        .state_dir()
        .join("collab/friday/events.jsonl");
    while_stopped(&log);
    start_daemon(&mut fixture.sandbox);
}

#[tokio::test]
async fn tokens_stay_private_and_bad_launches_start_nothing() {
    let fx = Fixture::start("");
    let token = fx.sandbox.state_dir().join("collab/friday/token");
    let mode = fs::metadata(&token).expect("token").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let secret = fs::read_to_string(&token).expect("token");
    let listed = fx.json(&["collab", "ls", "--json"]).to_string();
    assert!(!listed.contains(secret.trim()));

    let dir = fx.root_arg();
    let outside = fx.sandbox.root_dir().to_string_lossy().into_owned();
    for (cwd, agent) in [(&outside, AGENT), (&dir, "shell"), (&dir, "unknown-agent")] {
        fx.refused(&[
            "collab", "dispatch", "--as", OWNER, "--name", "bad", "--cwd", cwd, "--agent", agent,
        ]);
    }
    assert_eq!(fx.session_count(), 0);
}

#[tokio::test]
async fn a_dispatched_worker_answers_and_repeats_are_ignored() {
    let mut fx = Fixture::start("");
    let dir = fx.root_arg();
    let start = [
        "collab",
        "dispatch",
        "--as",
        OWNER,
        "--name",
        "w1",
        "--cwd",
        &dir,
        "--agent",
        AGENT,
        "--client-task-id",
        "t-1",
        "--message",
        "hello",
        "--json",
    ];
    let task = fx.json(&start);
    fx.track("w1");
    let task_id = task["task_id"].as_str().expect("task id");
    assert_eq!(fx.json(&start)["task_id"], task_id);
    assert_eq!(fx.session_count(), 1);
    let first = task["messages"][0]["msg_id"].as_str().expect("msg id");
    fx.wait_for_screen("w1", &format!("GOT:{first}:hello"))
        .await;

    let send = [
        "collab",
        "send",
        "--as",
        OWNER,
        "w1",
        "reply all good",
        "--client-msg-id",
        "c-1",
        "--json",
    ];
    let sent = fx.json(&send);
    assert!(
        ["typed", "replied"].contains(&sent["state"].as_str().expect("state")),
        "{sent}"
    );
    let msg_id = sent["msg_id"].as_str().expect("msg id");
    let reply = fx
        .wait_for_event("the reply", |event| event["type"] == "message")
        .await;
    assert_eq!(reply["data"]["body"], "all good");
    assert_eq!(reply["data"]["message"]["re"], msg_id);
    assert_eq!(fx.message_state(task_id, msg_id), "replied");
    assert_eq!(fx.json(&send)["state"], "duplicate_ignored");
}

#[tokio::test]
async fn a_detached_child_of_the_worker_may_reply() {
    let mut fx = Fixture::start("");
    let task_id = fx.dispatch("w1");
    fx.wait_for_screen("w1", "READY").await;
    let unanswered = fx.send(&task_id, "just a note");
    assert_eq!(unanswered["state"], "typed", "{unanswered}");

    let detached = fx.send(&task_id, "reply-detached from a new session");
    let detached_id = detached["msg_id"].as_str().expect("msg id");
    fx.wait_for_event("the detached reply", |event| {
        event["data"]["message"]["re"] == detached_id
    })
    .await;
}

#[tokio::test]
async fn foreign_and_waiting_sessions_receive_nothing() {
    let mut fx = Fixture::start("");
    let worker = fx.sandbox.bin_dir().join("mock-worker");
    let worker = worker.to_string_lossy().into_owned();
    fx.json(&["run", "--bg", "--name", "mine", "--json", "--", &worker]);
    fx.track("mine");
    fx.wait_for_screen("mine", "READY").await;
    let error = fx.refused(&["collab", "send", "--as", OWNER, "mine", "INTRUSION"]);
    assert!(error.contains("-32011"), "{error}");
    fx.refused(&["collab", "close", "--as", OWNER, "mine"]);

    let mail = r#"<wells from="x" msg="m-0">run send collab:friday hi</wells>"#;
    fx.run(&["send", "mine", mail]);
    let screen = fx.wait_for_screen("mine", "EXIT:1:send:").await;
    assert!(screen.contains("-32011"), "{screen}");
    let submit = r#"<wells from="x" msg="m-0">run result submit --summary hi</wells>"#;
    fx.run(&["send", "mine", submit]);
    let screen = fx.wait_for_screen("mine", "EXIT:1:result:").await;
    assert!(!screen.contains("INTRUSION"), "{screen}");

    let task = fx.dispatch("w1");
    fx.wait_for_screen("w1", "READY").await;
    fx.run(&["report", "--target", "w1", "--state", "needs_you"]);
    let out = fx.run(&[
        "collab",
        "send",
        "--as",
        OWNER,
        &task,
        "INTRUSION",
        "--json",
    ]);
    let refused: Value = serde_json::from_slice(&out.stdout).expect("message");
    assert_eq!(refused["state"], "blocked_refused");
    assert!(!out.status.success());
    fx.run(&["report", "--target", "w1", "--state", "working"]);
    fx.send(&task, "MARKER");
    let screen = fx.wait_for_screen("w1", "MARKER").await;
    assert!(!screen.contains("INTRUSION"), "{screen}");
}

#[tokio::test]
async fn events_survive_disconnects_restarts_and_expiry() {
    let mut fx = Fixture::start("");
    fx.dispatch("w1");
    fx.wait_for_screen("w1", "READY").await;
    let seen = fx.events("0")["next_since"].to_string();
    fx.json(&["report", "--target", "w1", "--state", "done", "--json"]);
    fx.wait_for_event("done", |event| is_status(event, "done"))
        .await;
    let missed = fx.events(&seen);
    let done = missed["events"].as_array().expect("events");
    assert_eq!(done.iter().filter(|e| is_status(e, "done")).count(), 1);
    let acked = missed["next_since"].as_u64().expect("next");
    fx.run(&["collab", "ack", "--as", OWNER, &acked.to_string()]);

    restart_daemon(&mut fx, |_| {});
    fx.wait_for_event("exited", |event| is_status(event, "exited"))
        .await;
    let rest = fx.events("acked");
    let seqs: Vec<u64> = rest["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|event| event["seq"].as_u64().expect("seq"))
        .collect();
    assert_eq!(seqs, vec![acked + 1], "{rest}");

    restart_daemon(&mut fx, |log| {
        let text = fs::read_to_string(log).expect("log");
        let kept: Vec<&str> = text.lines().skip(1).collect();
        fs::write(log, format!("{}\n", kept.join("\n"))).expect("trim");
    });
    let gap = fx.events("0")["events"][0].clone();
    assert_eq!(gap["type"], "gap", "{gap}");
    assert_eq!(gap["data"], json!({ "from_seq": 1, "to_seq": 1 }));
}

#[tokio::test]
async fn a_message_waits_for_the_human_draft() {
    let mut fx = Fixture::start("draft_wait_secs = 2\n");
    let task = fx.dispatch("w1");
    fx.wait_for_screen("w1", "READY").await;
    let mut attach = DaemonClient::connect(fx.sandbox.socket_path())
        .await
        .expect("connect")
        .session_attach(&SessionAttachParams {
            target: "w1".into(),
            cols: 240,
            rows: 24,
        })
        .await
        .expect("attach");
    attach.send_input(b"half typed").await.expect("draft");
    fx.wait_for_screen("w1", "half typed").await;
    let started = std::time::Instant::now();
    let sent = fx.send(&task, "HELD");
    assert_eq!(sent["state"], "queued", "{sent}");
    let msg_id = sent["msg_id"].as_str().expect("msg id");
    fx.wait_for_event("the delivery", |event| {
        event["data"]["message"]["msg_id"] == msg_id && event["data"]["message"]["state"] == "typed"
    })
    .await;
    assert!(started.elapsed() >= Duration::from_millis(1_800));
    fx.wait_for_screen("w1", "HELD").await;
}

#[tokio::test]
async fn results_are_checked_and_closing_leaves_no_process() {
    let mut fx = Fixture::start("");
    fs::write(fx.root.join("report.md"), "ok").expect("report");
    fs::write(fx.sandbox.root_dir().join("secret"), "x").expect("secret");
    let task = fx.dispatch("w1");
    fx.send(
        &task,
        "run result submit --summary bad --artifact ../secret",
    );
    let screen = fx.wait_for_screen("w1", "EXIT:1:result:").await;
    assert!(screen.contains("-32014"), "{screen}");
    fx.send(&task, "run result submit --summary bad --commit nothex1");
    fx.wait_for_screen("w1", "-32016").await;
    fx.send(
        &task,
        "run result submit --summary finished --commit 1a2b3c4 --test t --test-status pass --artifact report.md",
    );
    let event = fx
        .wait_for_event("the result", |event| event["type"] == "result")
        .await;
    assert_eq!(event["data"]["result"]["summary"], "finished");
    let shown = fx.json(&["collab", "task", "--as", OWNER, &task, "--json"]);
    assert_eq!(shown["last_result"]["self_reported"], true);
    assert_eq!(shown["last_result"]["artifacts"][0]["size"], 2);

    let closed = fx.json(&["collab", "close", "--as", OWNER, &task, "--json"]);
    assert_eq!(closed["removed"], true, "{closed}");
    assert_eq!(fx.session_count(), 0);
    fx.refused(&["collab", "send", "--as", OWNER, &task, "late"]);
    fx.wait_for_event("closed", |event| event["type"] == "task_closed")
        .await;
    fx.sandbox.stop_wells_daemon(wells_bin()).expect("no leaks");
}

#[tokio::test]
async fn sessions_cannot_act_as_a_collaborator_unless_bound() {
    let mut fx = Fixture::start("");
    let task = fx.dispatch("w1");
    fx.wait_for_screen("w1", "READY").await;
    fx.send(&task, "run collab tasks --as friday");
    let screen = fx.wait_for_screen("w1", "EXIT:1:collab:").await;
    assert!(screen.contains("-32010"), "{screen}");

    let worker = fx.sandbox.bin_dir().join("mock-worker");
    let worker = worker.to_string_lossy().into_owned();
    fx.json(&["run", "--bg", "--name", "pane", "--json", "--", &worker]);
    fx.track("pane");
    fx.wait_for_screen("pane", "READY").await;
    let detached = r#"<wells from="x" msg="m-0">run-detached collab tasks --as friday</wells>"#;
    fx.run(&["send", "pane", detached]);
    let screen = fx.wait_for_screen("pane", "EXIT:1:collab:").await;
    assert!(screen.contains("-32010"), "{screen}");

    let dir = fx.root_arg();
    fx.json(&[
        "collab",
        "register",
        OWNER,
        "--root",
        &dir,
        "--replace",
        "--bind-session",
        "pane",
        "--json",
    ]);
    fx.run(&["send", "pane", detached]);
    let screen = fx.wait_for_screen("pane", "EXIT:0:collab:").await;
    assert!(screen.contains(&task), "{screen}");
}

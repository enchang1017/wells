use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wells_test_harness::{McpClient, MockDaemon, TestSandbox, wait_until_blocking};

const BIN: &str = env!("CARGO_BIN_EXE_wells");
const AGENT: &str = "mock-worker";
const WAIT: Duration = Duration::from_secs(10);
const EXIT_LIMIT: Duration = Duration::from_secs(1);

fn registered_sandbox() -> TestSandbox {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = sandbox.state_dir().join("collab/friday");
    fs::create_dir_all(&dir).expect("collaborator dir");
    fs::write(dir.join("token"), "s3cret").expect("token");
    sandbox
}

fn serve(sandbox: &mut TestSandbox, extra: &[&str]) -> McpClient {
    let args = [&["mcp", "serve", "--as", "friday"], extra].concat();
    let mut client = McpClient::start(sandbox, BIN, &args).expect("start MCP server");
    let reply = client.initialize().expect("initialize");
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
    client
}

fn tool_names(client: &mut McpClient) -> Vec<String> {
    let reply = client.request("tools/list", json!({})).expect("tools/list");
    reply["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name").to_owned())
        .collect()
}

fn error_code(reply: &Value) -> &str {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    reply["result"]["structuredContent"]["error"]["code"]
        .as_str()
        .expect("error code")
}

fn silent_daemon(sandbox: &TestSandbox) -> Receiver<Value> {
    let listener = UnixListener::bind(sandbox.socket_path()).expect("bind silent daemon");
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let request = serde_json::from_str(&line).expect("request JSON");
            if sender.send(request).is_err() {
                return;
            }
        }
    });
    requests
}

#[test]
fn read_only_server_works_without_a_daemon_and_never_starts_one() {
    let mut sandbox = registered_sandbox();
    let mut client = serve(&mut sandbox, &[]);
    assert_eq!(
        tool_names(&mut client),
        [
            "wells_discover",
            "wells_tasks",
            "wells_task",
            "wells_read",
            "wells_events"
        ]
    );
    let hidden = client.call_tool("wells_dispatch", json!({})).expect("call");
    assert_eq!(hidden["error"]["code"], -32601);
    let [discover, tasks] = ["wells_discover", "wells_tasks"]
        .map(|name| client.call_tool(name, json!({})).expect("call"));
    assert_eq!(discover["result"]["isError"], false);
    assert_eq!(
        discover["result"]["structuredContent"]["daemon"]["running"],
        false
    );
    assert_eq!(error_code(&tasks), "daemon_not_running");
    assert!(!sandbox.socket_path().exists());
    assert!(client.close(EXIT_LIMIT).expect("exit").success());
    sandbox.assert_no_leaks().expect("no leaks");
}

#[test]
fn invalid_calls_never_reach_the_daemon() {
    let mut sandbox = registered_sandbox();
    let daemon = MockDaemon::start(sandbox.socket_path(), BTreeMap::new()).expect("mock daemon");
    let root = sandbox.state_dir().to_string_lossy().into_owned();
    let mut client = serve(&mut sandbox, &["--allow-mutate", "--root", &root]);
    let outside = sandbox.log_dir().to_path_buf();
    for (name, args) in [
        (
            "wells_dispatch",
            json!({ "name": "n", "cwd": outside, "agent": "claude", "message": "m" }),
        ),
        (
            "wells_dispatch",
            json!({ "name": "n", "cwd": root, "agent": "shell", "message": "m" }),
        ),
        (
            "wells_dispatch",
            json!({ "name": "n", "cwd": root, "agent": "claude", "message": "m", "env": {} }),
        ),
        ("wells_events", json!({ "limit": 201 })),
        ("wells_events", json!({ "wait_ms": 30001 })),
        ("wells_read", json!({ "task": "k-1", "lines": 501 })),
    ] {
        let reply = client.call_tool(name, args).expect(name);
        assert_eq!(error_code(&reply), "invalid_arguments");
    }
    client.send_line("not json").expect("send");
    assert_eq!(client.receive().expect("reply")["error"]["code"], -32700);
    assert!(daemon.requested_methods().is_empty());
}

#[test]
fn a_long_poll_can_be_cancelled_and_does_not_delay_exit() {
    let mut sandbox = registered_sandbox();
    let requests = silent_daemon(&sandbox);
    let mut client = serve(&mut sandbox, &[]);
    let call = json!({ "name": "wells_events", "arguments": { "since": 7, "wait_ms": 30000 } });
    let id = client.send_request("tools/call", call).expect("long poll");
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("daemon receives the poll");
    assert_eq!(
        request["params"],
        json!({ "as": "friday", "token": "s3cret", "since": 7, "limit": 100, "wait_ms": 30000, "follow": false })
    );
    client.request("ping", json!({})).expect("ping during poll");
    client.cancel(id).expect("cancel");
    client
        .request("ping", json!({}))
        .expect("ping after cancel");
    let disconnected = requests.recv_timeout(Duration::from_secs(5));
    assert_eq!(
        disconnected,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(client.close(EXIT_LIMIT).expect("exit").success());
}

#[test]
fn print_config_only_prints() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let before = fs::read_dir(sandbox.root_dir()).expect("list").count();
    let output = sandbox
        .run_wells_ok(
            BIN,
            &[
                "mcp",
                "print-config",
                "hermes",
                "--as",
                "friday",
                "--profile",
                "developer",
            ],
        )
        .expect("print-config");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(text.contains("hermes -p developer mcp add wells -- "));
    assert!(text.contains(" mcp serve --as friday\n"));
    let after = fs::read_dir(sandbox.root_dir()).expect("list").count();
    assert_eq!(before, after);
    let reserved = sandbox
        .run_wells(BIN, &["mcp", "serve", "--as", "wells"])
        .expect("run");
    assert_eq!(reserved.status.code(), Some(2));
}

struct Live {
    sandbox: TestSandbox,
    root: PathBuf,
    worker: PathBuf,
}

impl Live {
    fn start() -> Self {
        let mut sandbox = TestSandbox::new().expect("sandbox");
        let worker = sandbox
            .mock_agents()
            .write_collab_replier(AGENT, Path::new(BIN))
            .expect("worker");
        let agents = sandbox.root_dir().join("agents.json");
        let adapters = json!({ "adapters": [{ "kind": AGENT, "cli_binary": worker }] });
        fs::write(&agents, adapters.to_string()).expect("agents.json");
        fs::write(sandbox.state_dir().join("config.toml"), "").expect("config");
        let root = sandbox.root_dir().join("work");
        fs::create_dir(&root).expect("root");
        let started = sandbox
            .command(BIN)
            .env("WELLS_AGENTS_CONFIG", &agents)
            .args(["server", "start", "--json"])
            .output()
            .expect("start daemon");
        assert!(started.status.success(), "{started:?}");
        let status: Value = serde_json::from_slice(&started.stdout).expect("status");
        track(&mut sandbox, &status["pid"]);
        let live = Self {
            sandbox,
            root,
            worker,
        };
        let root = live.root.to_string_lossy().into_owned();
        live.json(&["collab", "register", "friday", "--root", &root, "--json"]);
        live
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.sandbox.run_wells_ok(BIN, args).expect("wells");
        serde_json::from_slice(&output.stdout).expect("JSON output")
    }

    fn track_session(&mut self, name: &str) {
        let info = self.json(&["get", name, "--json"]);
        track(&mut self.sandbox, &info["process"]["pid"]);
    }

    fn session_count(&self) -> usize {
        let listed = self.json(&["ls", "--json"]);
        listed["sessions"].as_array().expect("sessions").len()
    }

    fn screen(&self, name: &str) -> String {
        let output = self
            .sandbox
            .run_wells_ok(BIN, &["read", name])
            .expect("read");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

fn track(sandbox: &mut TestSandbox, pid: &Value) {
    let pid = pid.as_u64().expect("pid");
    sandbox.track_pgid(u32::try_from(pid).expect("pid range"));
}

fn tool(client: &mut McpClient, name: &str, args: Value) -> Value {
    let reply = client.call_tool(name, args).expect(name);
    assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
    reply["result"]["structuredContent"].clone()
}

fn wait_for_output(client: &mut McpClient, task: &str, needle: &str) {
    wait_until_blocking(WAIT, needle, || {
        let read = tool(client, "wells_read", json!({ "task": task }));
        let content = read["content"].as_str().expect("content");
        content.replace('\n', "").contains(needle)
    })
    .expect("worker output");
}

fn next_events(client: &mut McpClient, since: u64, wait_ms: u64) -> (Vec<Value>, u64) {
    let args = json!({ "since": since, "wait_ms": wait_ms });
    let batch = tool(client, "wells_events", args);
    let events = batch["events"].as_array().expect("events").clone();
    (events, batch["next_since"].as_u64().expect("next_since"))
}

fn wait_for_reply(client: &mut McpClient, msg_id: &Value) -> u64 {
    let mut since = 0;
    let mut answered = false;
    wait_until_blocking(WAIT, "the worker's reply", || {
        let (events, next) = next_events(client, since, 1000);
        since = next;
        answered |= events.iter().any(|event| {
            event["type"] == "message"
                && event["data"]["body"] == "all good"
                && event["data"]["message"]["re"] == *msg_id
        });
        answered && events.is_empty()
    })
    .expect("reply event");
    since
}

fn expect_early_done(live: &Live, client: &mut McpClient, since: u64) -> u64 {
    let quiet = Instant::now();
    let (events, _) = next_events(client, since, 300);
    assert!(events.is_empty(), "{events:?}");
    assert!(quiet.elapsed() >= Duration::from_millis(300));

    let begun = Instant::now();
    let call = json!({ "name": "wells_events", "arguments": { "since": since, "wait_ms": 30000 } });
    let id = client.send_request("tools/call", call).expect("long poll");
    client
        .call_tool("wells_tasks", json!({}))
        .expect("tasks during poll");
    live.json(&["report", "--target", "w1", "--state", "done", "--json"]);
    let reply = client.receive().expect("early reply");
    assert!(begun.elapsed() < WAIT);
    assert_eq!(reply["id"], id);
    let batch = &reply["result"]["structuredContent"];
    assert_eq!(batch["events"][0]["type"], "status", "{batch}");
    assert_eq!(batch["events"][0]["data"]["state"], "done");
    batch["next_since"].as_u64().expect("next_since")
}

#[test]
fn a_real_worker_is_dispatched_messaged_watched_and_closed() {
    let mut live = Live::start();
    let mut client = serve(&mut live.sandbox, &["--allow-mutate"]);
    assert_eq!(tool_names(&mut client).len(), 9);
    let found = tool(&mut client, "wells_discover", json!({}));
    assert_eq!(found["daemon"]["running"], true);

    let dispatch = json!({
        "name": "w1", "cwd": live.root, "agent": AGENT, "message": "hello", "client_task_id": "t-1"
    });
    let task = tool(&mut client, "wells_dispatch", dispatch.clone());
    live.track_session("w1");
    let task_id = task["task_id"].as_str().expect("task id").to_owned();
    let repeated = tool(&mut client, "wells_dispatch", dispatch);
    assert_eq!(repeated["task_id"], task["task_id"]);
    assert_eq!(live.session_count(), 1);
    wait_for_output(&mut client, &task_id, ":hello");

    let send = json!({ "task": task_id, "text": "reply all good" });
    let sent = tool(&mut client, "wells_send", send);
    let state = sent["state"].as_str().expect("state");
    assert!(["typed", "replied"].contains(&state), "{sent}");
    let since = wait_for_reply(&mut client, &sent["msg_id"]);
    let seq = expect_early_done(&live, &mut client, since);
    let acked = tool(&mut client, "wells_ack", json!({ "seq": seq }));
    assert_eq!(acked["acked_seq"], seq);

    let closed = tool(&mut client, "wells_close", json!({ "task": task_id }));
    assert_eq!(closed["removed"], true, "{closed}");
    assert_eq!(live.session_count(), 0);
    assert!(client.close(EXIT_LIMIT).expect("exit").success());
    live.sandbox.stop_wells_daemon(BIN).expect("no orphans");
}

#[test]
fn sessions_of_other_people_are_out_of_reach() {
    let mut live = Live::start();
    let worker = live.worker.to_string_lossy().into_owned();
    live.json(&["run", "--bg", "--name", "mine", "--json", "--", &worker]);
    live.track_session("mine");
    let mut client = serve(&mut live.sandbox, &["--allow-mutate"]);
    for (name, args) in [
        ("wells_send", json!({ "task": "mine", "text": "INTRUSION" })),
        ("wells_read", json!({ "task": "mine" })),
        ("wells_close", json!({ "task": "mine" })),
    ] {
        let reply = client.call_tool(name, args).expect(name);
        assert_eq!(error_code(&reply), "not_owned", "{name}");
    }
    let outside = json!({
        "name": "w1", "cwd": live.sandbox.root_dir(), "agent": AGENT, "message": "m"
    });
    let reply = client
        .call_tool("wells_dispatch", outside)
        .expect("dispatch");
    assert_eq!(error_code(&reply), "outside_roots");
    assert_eq!(live.session_count(), 1);
    assert!(!live.screen("mine").contains("INTRUSION"));
}

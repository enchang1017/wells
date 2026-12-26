use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use wells_core::ENV_WELLS_AGENTS_CONFIG;
use wells_test_harness::{RawSocketClient, TestSandbox, wait_until};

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

struct Bridge(Child);

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Fixture {
    fn bridge(&self, sink: &str) -> Bridge {
        let child = self
            .sandbox
            .command(wells_bin())
            .args(["collab", "bridge", "--as", OWNER, "--sink", sink])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("bridge");
        Bridge(child)
    }

    fn report(&self, state: &str) {
        self.json(&["report", "--target", "w1", "--state", state, "--json"]);
    }

    fn acked(&self) -> u64 {
        self.events("acked")["acked_seq"].as_u64().expect("acked")
    }

    async fn wait_for_ack(&self, seq: u64) {
        wait_until(WAIT, POLL, &format!("seq {seq} acknowledged"), || async {
            (self.acked() >= seq).then_some(())
        })
        .await
        .expect("acknowledged");
    }
}

fn event_files(dir: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .expect("sink")
        .map(|entry| entry.expect("entry"))
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.metadata().expect("metadata").ino())
        })
        .collect();
    files.sort();
    files
}

#[tokio::test]
async fn the_file_sink_resumes_after_kill_and_daemon_restart() {
    let mut fx = Fixture::start("");
    let dir = fx.sandbox.root_dir().join("sink");
    let sink = format!("file:{}", dir.display());
    let error = fx.refused(&["collab", "bridge", "--as", OWNER, "--sink", &sink]);
    assert!(error.contains("not an existing directory"), "{error}");
    fs::create_dir(&dir).expect("sink");

    fx.dispatch("w1");
    let first = fx.bridge(&sink);
    fx.wait_for_ack(1).await;
    drop(first);
    let before = event_files(&dir);
    assert_eq!(before[0].0, "00000000000000000001-task_started.json");

    fx.report("done");
    let second = fx.bridge(&sink);
    fx.wait_for_ack(2).await;
    let after = event_files(&dir);
    assert_eq!(after[..before.len()], before[..]);
    assert_eq!(after[1].0, "00000000000000000002-status.json");
    for (name, _) in &after {
        let mode = fs::metadata(dir.join(name)).expect("file").permissions();
        assert_eq!(mode.mode() & 0o777, 0o600, "{name}");
    }

    fx.json(&["server", "stop", "--json"]);
    start_daemon(&mut fx.sandbox);
    fx.wait_for_ack(3).await;
    let names: Vec<_> = event_files(&dir)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names.len(), 3, "{names:?}");
    let cursor = fs::read_to_string(dir.join("cursor")).expect("cursor");
    assert_eq!(cursor, "3\n");
    drop(second);
}

#[tokio::test]
async fn the_stdout_sink_prints_and_acknowledges_each_event() {
    let mut fx = Fixture::start("");
    fx.dispatch("w1");
    let mut bridge = fx.bridge("stdout");
    let stdout = bridge.0.stdout.take().expect("stdout");
    let line = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).map(|_| line)
    });
    let line = tokio::time::timeout(WAIT, line)
        .await
        .expect("a line in time")
        .expect("reader")
        .expect("line");
    let event: Value = serde_json::from_str(&line).expect("event JSON");
    assert_eq!(
        (&event["seq"], &event["type"]),
        (&json!(1), &json!("task_started"))
    );
    fx.wait_for_ack(1).await;
}

#[tokio::test]
async fn following_streams_replayed_then_live_events() {
    let mut fx = Fixture::start("");
    fx.dispatch("w1");
    let token = fs::read_to_string(fx.sandbox.state_dir().join("collab/friday/token"));
    let mut client = RawSocketClient::wait_and_connect(fx.sandbox.socket_path(), WAIT)
        .await
        .expect("connect");
    let params = json!({
        "as": OWNER, "token": token.expect("token").trim(), "since": 0, "follow": true
    });
    let answer = client
        .rpc_call(1, "collab.events", params, WAIT)
        .await
        .expect("subscribed");
    assert_eq!(
        answer["result"],
        json!({ "subscribed": true, "replayed": 1 })
    );
    let replayed = client.recv_json(WAIT).await.expect("replayed");
    assert_eq!(replayed["method"], "collab.event");
    assert_eq!(replayed["params"]["type"], "task_started");
    fx.report("done");
    let live = client.recv_json(WAIT).await.expect("live");
    assert_eq!(live["params"]["data"]["state"], "done");
    assert_eq!(fx.acked(), 0);
}

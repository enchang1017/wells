use std::sync::Mutex;

use super::super::roots::RootLimit;
use super::*;
use tokio::io::{
    AsyncBufReadExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf, duplex, split,
};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use wells_protocol::error_code;

const LIMIT: Duration = Duration::from_secs(5);

struct FakeRunner {
    started: mpsc::UnboundedSender<ToolCall>,
    finished: Arc<Mutex<Vec<ToolCall>>>,
    release: Arc<Notify>,
}

impl ToolRunner for FakeRunner {
    async fn run(&self, call: ToolCall) -> ToolResult {
        self.started.send(call.clone()).expect("test is listening");
        match &call {
            ToolCall::Discover => {}
            ToolCall::Task { task } if task == "foreign" => {
                return Err(ToolFailure::new("not_owned", "task is not yours"));
            }
            ToolCall::Task { task } if task == "panic" => panic!("scripted panic"),
            _ => self.release.notified().await,
        }
        self.finished.lock().expect("finished").push(call);
        Ok(ToolSuccess {
            summary: "ok".to_owned(),
            data: json!({ "value": 1 }),
        })
    }
}

struct Client {
    input: WriteHalf<DuplexStream>,
    output: Lines<BufReader<ReadHalf<DuplexStream>>>,
    started: mpsc::UnboundedReceiver<ToolCall>,
    finished: Arc<Mutex<Vec<ToolCall>>>,
    release: Arc<Notify>,
    server: JoinHandle<io::Result<()>>,
}

impl Client {
    fn start(allow_mutate: bool) -> Self {
        let (client, server) = duplex(64 * 1024);
        let (read, write) = split(server);
        let (input_read, input) = split(client);
        let (started_tx, started) = mpsc::unbounded_channel();
        let finished = Arc::new(Mutex::new(Vec::new()));
        let release = Arc::new(Notify::new());
        let runner = FakeRunner {
            started: started_tx,
            finished: Arc::clone(&finished),
            release: Arc::clone(&release),
        };
        let policy = ToolPolicy {
            allow_mutate,
            agents: vec!["claude".to_owned()],
            roots: RootLimit::default(),
        };
        Self {
            input,
            output: BufReader::new(input_read).lines(),
            started,
            finished,
            release,
            server: tokio::spawn(serve(runner, policy, BufReader::new(read), write)),
        }
    }

    async fn initialized(allow_mutate: bool) -> Self {
        let mut client = Self::start(allow_mutate);
        let params = json!({ "protocolVersion": "2025-11-25" });
        client.request(0, "initialize", params).await;
        assert_eq!(client.reply().await["id"], 0);
        client
    }

    async fn send(&mut self, line: &str) {
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .expect("write");
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(&message.to_string()).await;
    }

    async fn call(&mut self, id: u64, name: &str, args: Value) {
        let params = json!({ "name": name, "arguments": args });
        self.request(id, "tools/call", params).await;
    }

    async fn cancel(&mut self, id: u64) {
        let params = json!({ "requestId": id });
        let note =
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": params });
        self.send(&note.to_string()).await;
    }

    async fn reply(&mut self) -> Value {
        let line = tokio::time::timeout(LIMIT, self.output.next_line())
            .await
            .expect("reply in time")
            .expect("read")
            .expect("open output");
        serde_json::from_str(&line).expect("JSON reply")
    }

    async fn wait_started(&mut self) -> ToolCall {
        tokio::time::timeout(LIMIT, self.started.recv())
            .await
            .expect("started in time")
            .expect("runner alive")
    }

    async fn close(mut self) -> io::Result<()> {
        self.input.shutdown().await.expect("shutdown");
        tokio::time::timeout(LIMIT, self.server)
            .await
            .expect("server exits")
            .expect("server task")
    }
}

#[tokio::test]
async fn tools_need_initialize_but_ping_does_not() {
    let mut client = Client::start(false);
    client.request(1, "tools/list", json!({})).await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::INVALID_REQUEST
    );
    client.request(2, "ping", json!({})).await;
    assert_eq!(client.reply().await["result"], json!({}));
}

#[tokio::test]
async fn modern_discovery_probe_gets_an_error_so_clients_fall_back() {
    let mut client = Client::start(false);
    client.request(1, "server/discover", json!({})).await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::METHOD_NOT_FOUND
    );
}

#[tokio::test]
async fn unsupported_methods_and_hidden_tools_are_not_found() {
    let mut client = Client::initialized(false).await;
    for method in ["resources/list", "prompts/list", "logging/setLevel"] {
        client.request(1, method, json!({})).await;
        assert_eq!(
            client.reply().await["error"]["code"],
            error_code::METHOD_NOT_FOUND
        );
    }
    client.call(2, "wells_dispatch", json!({})).await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::METHOD_NOT_FOUND
    );
    assert!(client.started.try_recv().is_err());
}

#[tokio::test]
async fn success_carries_text_and_structured_content() {
    let mut client = Client::initialized(false).await;
    client
        .request(1, "tools/call", json!({ "name": "wells_discover" }))
        .await;
    assert_eq!(
        client.reply().await["result"],
        json!({
            "content": [{ "type": "text", "text": "ok" }],
            "structuredContent": { "value": 1 },
            "isError": false,
        })
    );
}

#[tokio::test]
async fn backend_and_argument_failures_are_tool_errors() {
    let mut client = Client::initialized(false).await;
    client
        .call(1, "wells_task", json!({ "task": "foreign" }))
        .await;
    let reply = client.reply().await;
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "not_owned"
    );
    client.wait_started().await;

    client
        .call(2, "wells_read", json!({ "task": "t", "lines": 501 }))
        .await;
    let reply = client.reply().await;
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "invalid_arguments"
    );
    assert!(client.started.try_recv().is_err());
}

#[tokio::test]
async fn a_long_poll_does_not_block_other_requests() {
    let mut client = Client::initialized(false).await;
    client
        .call(1, "wells_events", json!({ "wait_ms": 30000 }))
        .await;
    client.wait_started().await;
    client.request(2, "ping", json!({})).await;
    assert_eq!(client.reply().await["id"], 2);
    client.release.notify_one();
    assert_eq!(client.reply().await["id"], 1);
}

#[tokio::test]
async fn cancelling_a_read_aborts_it_without_a_reply() {
    let mut client = Client::initialized(false).await;
    client
        .call(1, "wells_events", json!({ "wait_ms": 30000 }))
        .await;
    client.wait_started().await;
    client.cancel(1).await;
    client.cancel(99).await;
    client.request(2, "ping", json!({})).await;
    assert_eq!(client.reply().await["id"], 2);
    client.release.notify_one();
    client.request(3, "ping", json!({})).await;
    assert_eq!(client.reply().await["id"], 3);
    assert!(client.finished.lock().expect("finished").is_empty());
}

#[tokio::test]
async fn cancelling_a_mutation_only_hides_its_reply() {
    let mut client = Client::initialized(true).await;
    client.call(1, "wells_close", json!({ "task": "t" })).await;
    let call = client.wait_started().await;
    client.cancel(1).await;
    client.request(2, "ping", json!({})).await;
    assert_eq!(client.reply().await["id"], 2);
    client.release.notify_one();
    let finished = Arc::clone(&client.finished);
    client.close().await.expect("clean exit");
    assert_eq!(*finished.lock().expect("finished"), [call]);
}

#[tokio::test]
async fn duplicate_ids_and_excess_calls_are_refused() {
    let mut client = Client::initialized(false).await;
    for id in 1..=MAX_IN_FLIGHT as u64 {
        client.call(id, "wells_tasks", json!({})).await;
        client.wait_started().await;
    }
    client.request(1, "ping", json!({})).await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::INVALID_REQUEST
    );
    client.call(99, "wells_tasks", json!({})).await;
    assert_eq!(
        client.reply().await["result"]["structuredContent"]["error"]["code"],
        "busy"
    );
}

#[tokio::test]
async fn a_panicking_call_still_gets_an_error_reply() {
    let mut client = Client::initialized(false).await;
    client
        .call(1, "wells_task", json!({ "task": "panic" }))
        .await;
    let reply = client.reply().await;
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["error"]["code"], error_code::INTERNAL_ERROR);
}

#[tokio::test]
async fn bad_lines_do_not_end_the_session() {
    let mut client = Client::initialized(false).await;
    client.send("{oops").await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::PARSE_ERROR
    );
    client.send(&"x".repeat(MAX_LINE_BYTES + 1)).await;
    assert_eq!(
        client.reply().await["error"]["code"],
        error_code::INVALID_REQUEST
    );
    client.request(1, "ping", json!({})).await;
    assert_eq!(client.reply().await["id"], 1);
}

#[tokio::test]
async fn end_of_input_exits_even_with_a_long_poll_running() {
    let mut client = Client::initialized(false).await;
    client
        .call(1, "wells_events", json!({ "wait_ms": 30000 }))
        .await;
    client.wait_started().await;
    let begun = std::time::Instant::now();
    client.close().await.expect("clean exit");
    assert!(begun.elapsed() < Duration::from_secs(1));
}

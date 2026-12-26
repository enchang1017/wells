use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt};
use tokio::task::{AbortHandle, JoinSet};
use wells_protocol::{JsonRpcError, JsonRpcResponse, RequestId, encode_ndjson_line};

use super::line_reader::{Line, LineReader};
use super::protocol::{Inbound, initialize_result, oversized_line, parse_line};
use super::tools::{CallError, ToolCall, ToolPolicy, list_tools, parse_call};

pub const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_IN_FLIGHT: usize = 16;
const EOF_DRAIN: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSuccess {
    pub summary: String,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolFailure {
    pub summary: String,
    pub data: Value,
}

impl ToolFailure {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            summary: format!("{code}: {message}"),
            data: json!({ "error": { "code": code, "message": message } }),
        }
    }
}

pub type ToolResult = Result<ToolSuccess, ToolFailure>;

pub trait ToolRunner: Send + Sync + 'static {
    fn run(&self, call: ToolCall) -> impl Future<Output = ToolResult> + Send;
}

struct Running {
    abort: AbortHandle,
    mutation: bool,
}

enum Step {
    Reply(JsonRpcResponse),
    Start(RequestId, ToolCall),
}

struct Server<T> {
    runner: Arc<T>,
    policy: ToolPolicy,
    initialized: bool,
    running: HashMap<RequestId, Running>,
    calls: JoinSet<(RequestId, ToolResult)>,
}

pub async fn serve<T, R, W>(
    runner: T,
    policy: ToolPolicy,
    input: R,
    mut output: W,
) -> io::Result<()>
where
    T: ToolRunner,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = LineReader::new(input, MAX_LINE_BYTES);
    let mut server = Server {
        runner: Arc::new(runner),
        policy,
        initialized: false,
        running: HashMap::new(),
        calls: JoinSet::new(),
    };
    loop {
        let reply = tokio::select! {
            line = lines.next() => match line? {
                Some(line) => server.accept(line),
                None => break,
            },
            Some(reply) = server.finished() => reply,
        };
        if let Some(reply) = reply {
            write_message(&mut output, &reply).await?;
        }
    }
    tokio::time::timeout(EOF_DRAIN, drain(&mut server, &mut output))
        .await
        .unwrap_or(Ok(()))
}

async fn drain<T, W>(server: &mut Server<T>, output: &mut W) -> io::Result<()>
where
    T: ToolRunner,
    W: AsyncWrite + Unpin,
{
    while let Some(reply) = server.finished().await {
        if let Some(reply) = reply {
            write_message(output, &reply).await?;
        }
    }
    Ok(())
}

impl<T: ToolRunner> Server<T> {
    fn accept(&mut self, line: Line) -> Option<JsonRpcResponse> {
        let inbound = match line {
            Line::Text(text) => parse_line(&text),
            Line::Oversized => return Some(oversized_line(MAX_LINE_BYTES)),
        };
        match inbound {
            Inbound::Request { id, method, params } => match self.route(id, &method, params) {
                Step::Reply(reply) => Some(reply),
                Step::Start(id, call) => {
                    self.start(id, call);
                    None
                }
            },
            Inbound::Cancel(id) => {
                self.cancel(&id);
                None
            }
            Inbound::Rejected(reply) => Some(reply),
            Inbound::Ignored => None,
        }
    }

    fn route(&mut self, id: RequestId, method: &str, params: Value) -> Step {
        if self.running.contains_key(&id) {
            return fail(id, JsonRpcError::invalid_request("request id is in use"));
        }
        let result = match method {
            "initialize" => initialize_result(&params).inspect(|_| self.initialized = true),
            "ping" => Ok(json!({})),
            "tools/list" | "tools/call" if !self.initialized => {
                Err(JsonRpcError::invalid_request("initialize first"))
            }
            "tools/list" => Ok(list_tools(&self.policy)),
            "tools/call" => return self.route_call(id, params),
            _ => Err(JsonRpcError::method_not_found(method)),
        };
        match result {
            Ok(value) => Step::Reply(JsonRpcResponse::ok(id, value)),
            Err(err) => fail(id, err),
        }
    }

    fn route_call(&self, id: RequestId, params: Value) -> Step {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return fail(id, JsonRpcError::invalid_params("name must be a string"));
        };
        let args = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(args) => args.clone(),
        };
        let failure = match parse_call(name, args, &self.policy) {
            Err(CallError::UnknownTool(name)) => {
                return fail(id, JsonRpcError::method_not_found(name));
            }
            Err(CallError::InvalidArguments(message)) => {
                ToolFailure::new("invalid_arguments", &message)
            }
            Ok(_) if self.running.len() >= MAX_IN_FLIGHT => ToolFailure::new(
                "busy",
                &format!("at most {MAX_IN_FLIGHT} calls may run at once"),
            ),
            Ok(call) => return Step::Start(id, call),
        };
        Step::Reply(JsonRpcResponse::ok(id, render(Err(failure))))
    }

    fn start(&mut self, id: RequestId, call: ToolCall) {
        let runner = Arc::clone(&self.runner);
        let mutation = call.is_mutation();
        let task_id = id.clone();
        let abort = self
            .calls
            .spawn(async move { (task_id, runner.run(call).await) });
        self.running.insert(id, Running { abort, mutation });
    }

    fn cancel(&mut self, id: &RequestId) {
        if let Some(running) = self.running.remove(id)
            && !running.mutation
        {
            running.abort.abort();
        }
    }

    async fn finished(&mut self) -> Option<Option<JsonRpcResponse>> {
        match self.calls.join_next().await? {
            Ok((id, result)) => Some(
                self.running
                    .remove(&id)
                    .map(|_| JsonRpcResponse::ok(id, render(result))),
            ),
            Err(err) if err.is_cancelled() => Some(None),
            Err(err) => {
                eprintln!("wells mcp: tool call failed: {err}");
                Some(self.reply_for_lost_call())
            }
        }
    }

    fn reply_for_lost_call(&mut self) -> Option<JsonRpcResponse> {
        let id = self
            .running
            .iter()
            .find(|(_, running)| running.abort.is_finished())
            .map(|(id, _)| id.clone())?;
        self.running.remove(&id);
        let error = JsonRpcError::internal_error("tool call failed");
        Some(JsonRpcResponse::err(Some(id), error))
    }
}

fn fail(id: RequestId, error: JsonRpcError) -> Step {
    Step::Reply(JsonRpcResponse::err(Some(id), error))
}

fn render(result: ToolResult) -> Value {
    let (text, data, is_error) = match result {
        Ok(success) => (success.summary, success.data, false),
        Err(failure) => (failure.summary, failure.data, true),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": data,
        "isError": is_error,
    })
}

async fn write_message<W: AsyncWrite + Unpin>(
    output: &mut W,
    message: &JsonRpcResponse,
) -> io::Result<()> {
    let line = encode_ndjson_line(message).map_err(io::Error::other)?;
    output.write_all(line.as_bytes()).await?;
    output.flush().await
}

#[cfg(test)]
#[path = "serve_tests.rs"]
mod tests;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use wells_core::discover::DiscoverReport;
use wells_protocol::collab::{
    CollabAckParams, CollabAckResult, CollabAuth, CollabCloseParams, CollabCloseResult,
    CollabDispatchParams, CollabEvent, CollabEventsParams, CollabEventsResult, CollabReadParams,
    CollabReadResult, CollabSendParams, CollabTaskGetParams, CollabTaskListParams,
    CollabTaskListResult, MessageInfo, MessageState, TaskInfo, collab_error, collab_method,
};
use wells_protocol::error_code;

use super::backend::{Backend, BackendError};
use super::serve::{ToolFailure, ToolResult, ToolRunner, ToolSuccess};
use super::tools::ToolCall;

pub struct CollabTools<B> {
    pub backend: B,
    pub collaborator: String,
    pub load_auth: fn(&str) -> Result<CollabAuth, String>,
}

impl<B: Backend> ToolRunner for CollabTools<B> {
    async fn run(&self, call: ToolCall) -> ToolResult {
        if call == ToolCall::Discover {
            let report = self.backend.discover().await;
            return success(discover_summary(&report), &report);
        }
        let auth = (self.load_auth)(&self.collaborator)
            .map_err(|message| ToolFailure::new("not_registered", &message))?;
        if call.is_mutation() {
            self.change(call, auth).await
        } else {
            self.look_up(call, auth).await
        }
    }
}

impl<B: Backend> CollabTools<B> {
    async fn look_up(&self, call: ToolCall, auth: CollabAuth) -> ToolResult {
        let CollabAuth { as_id, token } = auth;
        match call {
            ToolCall::Tasks { include_closed } => {
                let params = CollabTaskListParams {
                    as_id,
                    token,
                    include_closed,
                };
                self.forward(collab_method::TASK_LIST, &params, tasks_summary)
                    .await
            }
            ToolCall::Task { task } => {
                let params = CollabTaskGetParams { as_id, token, task };
                self.forward(collab_method::TASK_GET, &params, task_summary)
                    .await
            }
            ToolCall::Read { task, lines } => {
                let params = CollabReadParams {
                    as_id,
                    token,
                    task,
                    lines: Some(lines),
                };
                let summary = |read: &CollabReadResult| read.content.clone();
                self.forward(collab_method::READ, &params, summary).await
            }
            ToolCall::Events {
                since,
                limit,
                wait_ms,
            } => {
                let params = CollabEventsParams {
                    as_id,
                    token,
                    since,
                    limit: Some(limit),
                    wait_ms: Some(wait_ms),
                    follow: false,
                };
                self.forward(collab_method::EVENTS, &params, events_summary)
                    .await
            }
            _ => Err(unroutable()),
        }
    }

    async fn change(&self, call: ToolCall, auth: CollabAuth) -> ToolResult {
        let CollabAuth { as_id, token } = auth;
        match call {
            ToolCall::Dispatch {
                name,
                cwd,
                agent,
                message,
                client_task_id,
            } => {
                let params = CollabDispatchParams {
                    as_id,
                    token,
                    name,
                    cwd: cwd.to_string_lossy().into_owned(),
                    agent,
                    message: Some(message),
                    client_task_id,
                };
                self.forward(collab_method::DISPATCH, &params, task_summary)
                    .await
            }
            ToolCall::Send {
                task,
                text,
                client_msg_id,
            } => {
                let params = CollabSendParams {
                    as_id,
                    token,
                    task,
                    text,
                    client_msg_id,
                };
                self.forward(collab_method::SEND, &params, message_summary)
                    .await
            }
            ToolCall::Ack { seq } => {
                let params = CollabAckParams { as_id, token, seq };
                self.forward(collab_method::ACK, &params, ack_summary).await
            }
            ToolCall::Close { task } => {
                let params = CollabCloseParams { as_id, token, task };
                self.forward(collab_method::CLOSE, &params, close_summary)
                    .await
            }
            _ => Err(unroutable()),
        }
    }

    async fn forward<P, R>(
        &self,
        method: &str,
        params: &P,
        summary: impl Fn(&R) -> String + Send,
    ) -> ToolResult
    where
        P: Serialize + Sync,
        R: Serialize + DeserializeOwned + Send,
    {
        let result: R = self
            .backend
            .call(method, params)
            .await
            .map_err(tool_failure)?;
        success(summary(&result), &result)
    }
}

fn unroutable() -> ToolFailure {
    ToolFailure::new("internal_error", "this tool is not available")
}

fn success<R: Serialize>(summary: String, result: &R) -> ToolResult {
    serde_json::to_value(result)
        .map(|data| ToolSuccess { summary, data })
        .map_err(|err| ToolFailure::new("internal_error", &err.to_string()))
}

fn tool_failure(err: BackendError) -> ToolFailure {
    match err {
        BackendError::Unavailable(message) => {
            let failure = ToolFailure::new(
                "daemon_not_running",
                &format!("{message}; ask the user to start Wells"),
            );
            ToolFailure {
                data: json!({ "error": failure.data["error"], "daemon": { "running": false } }),
                ..failure
            }
        }
        BackendError::Rpc { code, .. } if code == error_code::METHOD_NOT_FOUND => ToolFailure::new(
            "daemon_too_old",
            "the Wells daemon is too old for this tool; ask the user to restart the Wells daemon",
        ),
        BackendError::Rpc { code, message } => ToolFailure::new(error_name(code), &message),
    }
}

fn error_name(code: i32) -> &'static str {
    match code {
        collab_error::CALL_FROM_SESSION => "call_from_session",
        collab_error::NOT_OWNED => "not_owned",
        collab_error::UNKNOWN_COLLABORATOR => "unknown_collaborator",
        collab_error::BAD_TOKEN => "bad_token",
        collab_error::OUTSIDE_ROOTS => "outside_roots",
        collab_error::AGENT_NOT_ALLOWED => "agent_not_allowed",
        collab_error::INVALID_RESULT => "invalid_result",
        collab_error::SESSION_MISMATCH => "session_mismatch",
        error_code::INVALID_PARAMS => "invalid_arguments",
        error_code::SESSION_NOT_FOUND => "session_not_found",
        error_code::SESSION_ALREADY_EXITED => "session_already_exited",
        error_code::TIMEOUT => "timeout",
        _ => "internal_error",
    }
}

fn wire<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => "unknown".to_owned(),
    }
}

fn discover_summary(report: &DiscoverReport) -> String {
    let agents: Vec<&str> = report
        .agents
        .iter()
        .filter(|agent| agent.on_path)
        .map(|agent| agent.kind.as_str())
        .collect();
    let daemon = match &report.daemon.version {
        Some(version) if report.daemon.running => format!("running ({version})"),
        _ if report.daemon.running => "running".to_owned(),
        _ => "not running".to_owned(),
    };
    let hint = report
        .daemon
        .hint
        .as_deref()
        .map(|hint| format!("\n{hint}"))
        .unwrap_or_default();
    format!(
        "Wells {}; daemon {daemon}; {} sessions; agents on PATH: {}{hint}",
        report.cli.version,
        report.sessions.len(),
        if agents.is_empty() {
            "none".to_owned()
        } else {
            agents.join(", ")
        },
    )
}

fn task_summary(task: &TaskInfo) -> String {
    let result = task
        .last_result
        .as_ref()
        .map(|result| {
            format!(
                "\nself-reported {}: {}",
                wire(&result.status),
                result.summary
            )
        })
        .unwrap_or_default();
    format!(
        "{} {} [{}] {} in {}{result}",
        task.task_id,
        task.name,
        wire(&task.state),
        task.agent,
        task.cwd
    )
}

fn tasks_summary(list: &CollabTaskListResult) -> String {
    if list.tasks.is_empty() {
        return "no tasks".to_owned();
    }
    let lines: Vec<String> = list.tasks.iter().map(task_summary).collect();
    lines.join("\n")
}

fn message_summary(message: &MessageInfo) -> String {
    let note = match message.state {
        MessageState::BlockedRefused => {
            " (the worker is waiting for a human; tell the user, do not retry)"
        }
        MessageState::Queued => " (not typed yet)",
        MessageState::TimedOut => " (delivery not confirmed; read the task before sending again)",
        MessageState::Replied => " (the worker already answered; see wells_events)",
        MessageState::DuplicateIgnored => " (already sent earlier)",
        _ => "",
    };
    format!("message {} {}{note}", message.msg_id, wire(&message.state))
}

fn ack_summary(ack: &CollabAckResult) -> String {
    format!("acknowledged up to {}", ack.acked_seq)
}

fn close_summary(closed: &CollabCloseResult) -> String {
    format!(
        "closed {} (killed: {}, removed: {})",
        closed.task_id, closed.killed, closed.removed
    )
}

fn events_summary(result: &CollabEventsResult) -> String {
    let lines = result.events.iter().map(event_line);
    let footer = format!(
        "{} events; continue with since={}; acknowledged up to {}",
        result.events.len(),
        result.next_since,
        result.acked_seq
    );
    lines.chain([footer]).collect::<Vec<_>>().join("\n")
}

fn event_line(event: &CollabEvent) -> String {
    let payload = serde_json::to_value(&event.payload).unwrap_or_default();
    let kind = payload["type"].as_str().unwrap_or("unknown");
    let task = event.task_id.as_deref().unwrap_or("-");
    let state = payload["data"]["state"]
        .as_str()
        .map(|state| format!(" {state}"))
        .unwrap_or_default();
    format!("#{} {task} {kind}{state}", event.seq)
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;

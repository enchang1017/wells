use std::io::Write;

use serde::Serialize;
use wells_protocol::collab::{
    CollabEvent, CollabEventPayload, CollaboratorInfo, MessageInfo, TaskInfo,
};

pub fn write_line(line: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")
        .and_then(|()| out.flush())
        .map_err(|err| format!("cannot write to stdout: {err}"))
}

pub fn write_json<T: Serialize>(value: &T) -> Result<(), String> {
    write_line(&to_json(value)?)
}

pub fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|err| format!("cannot encode JSON: {err}"))
}

pub fn wire_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => "unknown".to_owned(),
    }
}

pub fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub fn collaborator_line(info: &CollaboratorInfo) -> String {
    format!(
        "{}  tasks={} acked={}/{} roots={}",
        info.id,
        info.open_tasks,
        info.acked_seq,
        info.latest_seq,
        single_line(&info.roots.join(","))
    )
}

pub fn task_line(task: &TaskInfo) -> String {
    format!(
        "{}  {}  {}  {}  {}",
        task.task_id,
        wire_name(&task.state),
        single_line(&task.name),
        single_line(&task.agent),
        single_line(&task.cwd)
    )
}

pub fn message_line(message: &MessageInfo) -> String {
    let reason = message
        .reason
        .as_deref()
        .map(|reason| format!("  ({})", single_line(reason)))
        .unwrap_or_default();
    format!(
        "{}  {}  {}{reason}",
        message.msg_id,
        wire_name(&message.direction),
        wire_name(&message.state)
    )
}

pub fn task_details(task: &TaskInfo) -> Vec<String> {
    let result = task.last_result.as_ref().map(|result| {
        format!(
            "result (self-reported): {}  {}",
            wire_name(&result.status),
            single_line(&result.summary)
        )
    });
    std::iter::once(task_line(task))
        .chain(result)
        .chain(task.messages.iter().map(message_line))
        .collect()
}

pub fn event_type(payload: &CollabEventPayload) -> &'static str {
    match payload {
        CollabEventPayload::TaskStarted { .. } => "task_started",
        CollabEventPayload::Status { .. } => "status",
        CollabEventPayload::Delivery { .. } => "delivery",
        CollabEventPayload::Message { .. } => "message",
        CollabEventPayload::Result { .. } => "result",
        CollabEventPayload::TaskClosed { .. } => "task_closed",
        CollabEventPayload::Gap { .. } => "gap",
    }
}

fn event_detail(payload: &CollabEventPayload) -> String {
    match payload {
        CollabEventPayload::TaskStarted { task } => task.name.clone(),
        CollabEventPayload::Status { state, message, .. } => {
            format!("{} {}", wire_name(state), message.as_deref().unwrap_or(""))
        }
        CollabEventPayload::Delivery { message } => message_line(message),
        CollabEventPayload::Message {
            message,
            body,
            body_path,
        } => format!(
            "{} {}",
            message.msg_id,
            body.as_deref().or(body_path.as_deref()).unwrap_or("")
        ),
        CollabEventPayload::Result { result } => {
            format!("{} {}", wire_name(&result.status), result.summary)
        }
        CollabEventPayload::TaskClosed { killed, removed } => {
            format!("killed={killed} removed={removed}")
        }
        CollabEventPayload::Gap { from_seq, to_seq } => {
            format!("events {from_seq}-{to_seq} are no longer available")
        }
    }
}

pub fn event_line(event: &CollabEvent) -> String {
    format!(
        "{}  {}  {}  {}",
        event.seq,
        event.task_id.as_deref().unwrap_or("-"),
        event_type(&event.payload),
        single_line(event_detail(&event.payload).trim())
    )
}

use std::process::ExitCode;

use serde_json::Value;
use wells_core::{
    DaemonClient, RuntimePaths, SessionRecord, first_message_state, resolve_record, scan_records,
};
use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionInfo};

pub fn first_message_value(info: &SessionInfo) -> Option<Value> {
    first_message_state(&info.labels, info.process.is_exited())
        .and_then(|state| serde_json::to_value(state).ok())
}

pub fn session_json(info: &SessionInfo) -> Value {
    let mut value = serde_json::to_value(info).expect("session JSON serialization");
    if let (Value::Object(map), Some(first)) = (&mut value, first_message_value(info)) {
        map.insert("first_message".to_owned(), first);
    }
    value
}

pub fn info_from_record(record: &SessionRecord) -> SessionInfo {
    let process = match &record.process {
        ProcessState::Exited { .. } => record.process.clone(),
        _ => ProcessState::Exited {
            exit_code: None,
            signal: None,
            exited_at_ms: record.removed_at_ms.unwrap_or(record.created_at_ms),
        },
    };
    SessionInfo {
        id: record.id.clone(),
        address: record.address.clone(),
        name: record.name.clone(),
        labels: record.labels.clone(),
        command: record.command.clone(),
        cwd: record.cwd.clone(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: record.created_at_ms,
        process,
        status: record.status.clone(),
        meta: record.meta.clone(),
    }
}

fn history_info(paths: &RuntimePaths, target: &str) -> Option<SessionInfo> {
    let scan = scan_records(&paths.state_dir).ok()?;
    resolve_record(&scan.records, target)
        .ok()
        .map(info_from_record)
}

async fn live_info(paths: &RuntimePaths, target: &str) -> Result<SessionInfo, String> {
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .map_err(|err| err.to_string())?;
    client
        .session_get(target)
        .await
        .map(|found| found.session)
        .map_err(|err| err.to_string())
}

pub fn add_first_message_fields(list: &mut Value, sessions: &[SessionInfo]) {
    let Some(items) = list.get_mut("sessions").and_then(Value::as_array_mut) else {
        return;
    };
    for (item, info) in items.iter_mut().zip(sessions) {
        if let (Value::Object(map), Some(first)) = (item, first_message_value(info)) {
            map.insert("first_message".to_owned(), first);
        }
    }
}

fn describe(info: &SessionInfo) -> String {
    let mut lines = vec![format!(
        "{} {} ({})",
        info.address.as_deref().unwrap_or("-"),
        info.name.as_deref().unwrap_or(info.id.as_str()),
        info.status.state
    )];
    lines.push(format!("  id:  {}", info.id));
    lines.push(format!("  cwd: {}", info.cwd));
    if let Some(state) = first_message_state(&info.labels, info.process.is_exited()) {
        let line = match (state.sent, state.reason.as_deref()) {
            (true, _) => format!("  first message: delivered ({})", state.status),
            (false, Some(reason)) => format!("  first message: {} — {reason}", state.status),
            (false, None) => format!("  first message: {}", state.status),
        };
        lines.push(line);
    }
    lines.join("\n")
}

pub async fn handle_get(paths: RuntimePaths, target: String, as_json: bool) -> ExitCode {
    let info = match live_info(&paths, &target).await {
        Ok(info) => info,
        Err(err) => match history_info(&paths, &target) {
            Some(info) => info,
            None => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
    };
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&session_json(&info)).expect("get JSON serialization")
        );
    } else {
        println!("{}", describe(&info));
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_core::FirstMessageOutcome;
    use wells_protocol::{AgentStatus, SessionId, SessionMeta};

    fn info(labels: std::collections::BTreeMap<String, String>, exited: bool) -> SessionInfo {
        SessionInfo {
            id: SessionId::new("abc"),
            address: Some("t2".into()),
            name: Some("worker".into()),
            labels,
            command: vec!["sh".into()],
            cwd: "/repo".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 0,
            process: if exited {
                ProcessState::Exited {
                    exit_code: Some(1),
                    signal: None,
                    exited_at_ms: 1,
                }
            } else {
                ProcessState::Starting
            },
            status: AgentStatus::default(),
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn session_json_adds_first_message_only_when_labelled() {
        let plain = session_json(&info(Default::default(), false));
        assert!(plain.get("first_message").is_none());
        let failed = session_json(&info(
            FirstMessageOutcome::send_failed("closed").to_labels(),
            false,
        ));
        assert_eq!(failed["first_message"]["sent"], false);
        assert_eq!(failed["first_message"]["reason"], "closed");
    }

    #[test]
    fn list_fields_follow_session_order() {
        let sessions = vec![
            info(Default::default(), false),
            info(FirstMessageOutcome::pending().to_labels(), true),
        ];
        let mut list = serde_json::json!({"sessions": [{"id": "a"}, {"id": "b"}]});
        add_first_message_fields(&mut list, &sessions);
        assert!(list["sessions"][0].get("first_message").is_none());
        assert_eq!(
            list["sessions"][1]["first_message"]["status"],
            "session_exited_before_ready"
        );
    }

    #[test]
    fn describe_mentions_undelivered_first_message() {
        let text = describe(&info(
            FirstMessageOutcome::timed_out(100, None).to_labels(),
            false,
        ));
        assert!(text.contains("first message: timed_out"), "{text}");
    }
}

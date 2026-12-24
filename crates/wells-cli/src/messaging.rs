use std::process::ExitCode;

use wells_core::message::envelope_from_session;
use wells_core::{DaemonClient, RuntimePaths};
use wells_protocol::{MessageEnvelope, SessionDeliverParams, SessionId, SessionInfo};

pub const ENV_SESSION_ID: &str = "WELLS_SESSION_ID";
pub const ENV_SESSION_ADDRESS: &str = "WELLS_SESSION_ADDRESS";
pub const ENV_SESSION_NAME: &str = "WELLS_SESSION_NAME";

fn env_value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

pub fn caller_session_id() -> Option<String> {
    env_value(ENV_SESSION_ID)
}

pub fn envelope_for_info(info: &SessionInfo) -> MessageEnvelope {
    envelope_from_session(
        info.address.as_deref(),
        info.name.as_deref(),
        info.id.as_str(),
    )
}

pub async fn caller_envelope(client: &mut DaemonClient, session_id: &str) -> MessageEnvelope {
    match client.session_get(session_id).await {
        Ok(found) if found.session.id.as_str() == session_id => envelope_for_info(&found.session),
        _ => envelope_from_session(
            env_value(ENV_SESSION_ADDRESS).as_deref(),
            env_value(ENV_SESSION_NAME).as_deref(),
            session_id,
        ),
    }
}

pub fn team_envelope(
    from_label: &str,
    sender: Option<&SessionId>,
    live_sessions: &[SessionInfo],
    team_name: &str,
    broadcast: bool,
) -> MessageEnvelope {
    let base = sender
        .and_then(|sid| live_sessions.iter().find(|s| &s.id == sid))
        .map(envelope_for_info)
        .unwrap_or_else(|| MessageEnvelope {
            from: from_label.to_owned(),
            ..MessageEnvelope::default()
        });
    MessageEnvelope {
        team: Some(team_name.to_owned()),
        to: broadcast.then(|| "all".to_owned()),
        ..base
    }
}

pub async fn send_as_agent(
    paths: RuntimePaths,
    target: String,
    text: String,
    no_enter: bool,
    caller: &str,
    as_json: bool,
) -> ExitCode {
    let envelope = match DaemonClient::connect(&paths.socket_path).await {
        Ok(mut client) => caller_envelope(&mut client, caller).await,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let params = SessionDeliverParams {
        target,
        text,
        no_enter,
        envelope: Some(envelope),
        ..SessionDeliverParams::default()
    };
    crate::handle_deliver(paths, params, as_json).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_protocol::{AgentStatus, ProcessState, SessionMeta};

    fn info(id: &str, address: Option<&str>, name: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: address.map(str::to_owned),
            name: name.map(str::to_owned),
            labels: Default::default(),
            command: vec!["sh".into()],
            cwd: "/".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 0,
            process: ProcessState::Starting,
            status: AgentStatus::default(),
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn team_envelope_uses_the_resolved_sender_session() {
        let live = vec![info("s1", Some("t1"), Some("lead"))];
        let env = team_envelope("lead", Some(&SessionId::new("s1")), &live, "alpha", false);
        assert_eq!(env.from, "t1 lead");
        assert_eq!(env.reply.as_deref(), Some("wells send t1 \"...\""));
        assert_eq!(env.team.as_deref(), Some("alpha"));
        assert_eq!(env.to, None);
    }

    #[test]
    fn team_envelope_falls_back_to_the_label_without_reply() {
        let env = team_envelope("operator", None, &[], "alpha", true);
        assert_eq!(env.from, "operator");
        assert_eq!(env.reply, None);
        assert_eq!(env.to.as_deref(), Some("all"));
    }

    #[test]
    fn envelope_for_info_replies_to_short_address() {
        let env = envelope_for_info(&info("abc", Some("t4"), None));
        assert_eq!(env.from, "t4");
        assert_eq!(env.reply.as_deref(), Some("wells send t4 \"...\""));
    }
}

use std::path::PathBuf;
use std::process::ExitCode;

use wells_protocol::SessionId;
use wells_protocol::collab::{CollabInboxPostParams, MessageInfo, collab_method};

use super::client::{call, finish, run_with_daemon};
use super::output::{message_line, write_json, write_line};
use crate::messaging::caller_session_id;

const PREFIX: &str = "collab:";

pub struct CollaboratorMessage {
    pub target: String,
    pub text: Option<String>,
    pub re: Option<String>,
    pub plain: bool,
    pub json: bool,
}

pub fn worker_session() -> Result<SessionId, String> {
    caller_session_id()
        .map(SessionId::new)
        .ok_or_else(|| "this command only works inside a Wells session".to_owned())
}

pub fn post_params(
    message: &CollaboratorMessage,
    session_id: SessionId,
) -> Result<CollabInboxPostParams, String> {
    let collaborator = message
        .target
        .strip_prefix(PREFIX)
        .ok_or_else(|| "--re only applies to collab:<id> targets".to_owned())?;
    if !message.plain {
        return Err("--raw, --keys and --no-enter do not apply to collab:<id> targets".to_owned());
    }
    let text = message
        .text
        .clone()
        .ok_or_else(|| "a message text is required".to_owned())?;
    Ok(CollabInboxPostParams {
        session_id,
        collaborator: collaborator.to_owned(),
        text,
        re: message.re.clone(),
    })
}

pub fn send_to_collaborator(
    socket: Option<PathBuf>,
    autostart: bool,
    message: CollaboratorMessage,
) -> ExitCode {
    let params = match worker_session().and_then(|id| post_params(&message, id)) {
        Ok(params) => params,
        Err(err) => return finish("send", Err(err)),
    };
    run_with_daemon(socket, autostart, "send", move |paths| async move {
        let posted: MessageInfo = call(&paths, collab_method::INBOX_POST, &params).await?;
        if message.json {
            write_json(&posted)?;
        } else {
            write_line(&message_line(&posted))?;
        }
        Ok(ExitCode::SUCCESS)
    })
}

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use wells_protocol::collab::{
    CollabEventPayload, CollabInboxPostParams, CollabReadParams, CollabReadResult,
    CollabResultSubmitParams, CollabSendParams, CollabTaskGetParams, CollabTaskListParams,
    CollabTaskListResult, MessageDirection, MessageInfo, MessageState, TaskInfo, TaskResult,
    limits,
};
use wells_protocol::{
    JsonRpcError, SessionDeliverParams, SessionId, SessionReadParams, error_code,
};

use super::events::EventDraft;
use super::messages::{Advance, MessageRecord, allows_retry, collab_envelope, state_for_delivery};
use super::results::build_result;
use super::store::{Collaborator, TaskRecord};
use super::{
    CollabService, OwnedTarget, PeerIdentity, new_id, not_owned, now_ms, storage_error,
    unknown_collaborator,
};
use crate::message::needs_offload;
use crate::message_store::prune_message_dir;
use crate::statefile::write_bytes_atomic;

const CLIENT_ID_MAX_CHARS: usize = 128;
const READ_LINES_DEFAULT: u32 = 100;
const DROPPED_REASON: &str = "the queued delivery was dropped before it was sent";
const REPEATED_REASON: &str = "a message with this client_msg_id was already accepted";

enum Begun {
    New(String),
    Duplicate(MessageInfo),
}

impl CollabService {
    pub(super) async fn send(
        self: &Arc<Self>,
        params: CollabSendParams,
        peer: PeerIdentity,
    ) -> Result<MessageInfo, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        validate_text(&params.text)?;
        validate_client_id("client_msg_id", params.client_msg_id.as_deref())?;
        let target = self.resolve_owned(&id, &params.task)?;
        match self.begin_message(&id, &target.task_id, params.client_msg_id)? {
            Begun::Duplicate(info) => Ok(info),
            Begun::New(msg_id) => self.deliver(&id, &target, &msg_id, params.text).await,
        }
    }

    fn begin_message(
        &self,
        id: &str,
        task_id: &str,
        client_msg_id: Option<String>,
    ) -> Result<Begun, JsonRpcError> {
        let now = now_ms();
        let msg_id = new_id("m", now)?;
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let task = task_of(found, id, task_id)?;
        let repeated = task.messages.iter().rev().find(|m| {
            client_msg_id.is_some()
                && m.info.client_msg_id == client_msg_id
                && !allows_retry(m.info.state)
        });
        if let Some(original) = repeated {
            return Ok(Begun::Duplicate(MessageInfo {
                state: MessageState::DuplicateIgnored,
                reason: Some(REPEATED_REASON.to_owned()),
                ..original.info.clone()
            }));
        }
        let record = MessageRecord::new(
            msg_id.clone(),
            task_id,
            MessageDirection::ToWorker,
            client_msg_id,
            None,
            now,
        );
        found
            .save_task(task.with_message(record))
            .map_err(storage_error)?;
        Ok(Begun::New(msg_id))
    }

    async fn deliver(
        self: &Arc<Self>,
        id: &str,
        target: &OwnedTarget,
        msg_id: &str,
        text: String,
    ) -> Result<MessageInfo, JsonRpcError> {
        let params = SessionDeliverParams {
            target: target.session_id.as_str().to_owned(),
            text,
            idempotency_key: Some(format!("collab:{id}:{msg_id}")),
            timeout_ms: Some(0),
            envelope: Some(collab_envelope(id, msg_id)),
            ..SessionDeliverParams::default()
        };
        let (result, receipt) = match self.sessions.deliver_tracked(params).await {
            Ok(delivered) => delivered,
            Err(err) => {
                let change = Advance::to(state_for_error(&err)).because(err.message.clone());
                self.advance(id, target, msg_id, change, false)?;
                return Err(err);
            }
        };
        let change = Advance {
            state: state_for_delivery(result.status, result.reason.is_some()),
            reason: result.reason,
            delivery_id: Some(result.delivery_id),
        };
        let queued = change.state == MessageState::Queued;
        let info = self.advance(id, target, msg_id, change, false)?;
        if queued {
            let service = Arc::clone(self);
            let (id, target, msg_id) = (id.to_owned(), target.clone(), msg_id.to_owned());
            tokio::spawn(async move {
                let change = match receipt.await {
                    Ok(done) => Advance {
                        state: state_for_delivery(done.status, done.reason.is_some()),
                        reason: done.reason,
                        delivery_id: None,
                    },
                    Err(_) => Advance::to(MessageState::Cancelled).because(DROPPED_REASON),
                };
                if let Err(err) = service.advance(&id, &target, &msg_id, change, true) {
                    eprintln!("wells: cannot record delivery of {msg_id}: {}", err.message);
                }
            });
        }
        Ok(info)
    }

    pub(super) fn advance(
        &self,
        id: &str,
        target: &OwnedTarget,
        msg_id: &str,
        change: Advance,
        notify: bool,
    ) -> Result<MessageInfo, JsonRpcError> {
        let now = now_ms();
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let task = task_of(found, id, &target.task_id)?;
        let current = task
            .message(msg_id)
            .ok_or_else(|| JsonRpcError::internal_error(format!("message {msg_id} is missing")))?;
        let Some(next) = current.advanced(&change, now) else {
            return Ok(current.info.clone());
        };
        found
            .save_task(task.with_replaced_message(next.clone()))
            .map_err(storage_error)?;
        if notify {
            let draft = EventDraft {
                task_id: Some(target.task_id.clone()),
                session_id: Some(target.session_id.clone()),
                payload: CollabEventPayload::Delivery {
                    message: next.info.clone(),
                },
            };
            found.append(draft, now).map_err(storage_error)?;
        }
        Ok(next.info)
    }

    pub(super) fn read(
        &self,
        params: CollabReadParams,
        peer: PeerIdentity,
    ) -> Result<CollabReadResult, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        let target = self.resolve_owned(&id, &params.task)?;
        let lines = params
            .lines
            .unwrap_or(READ_LINES_DEFAULT)
            .clamp(1, limits::READ_LINES_MAX);
        let content = self
            .sessions
            .read(SessionReadParams {
                target: target.session_id.as_str().to_owned(),
                lines: Some(lines as usize),
                raw: false,
            })?
            .content;
        Ok(CollabReadResult {
            task_id: target.task_id,
            session_id: target.session_id,
            lines: u32::try_from(content.lines().count()).unwrap_or(lines),
            content,
        })
    }

    pub(super) fn task_get(
        &self,
        params: CollabTaskGetParams,
        peer: PeerIdentity,
    ) -> Result<TaskInfo, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        let by_id = self
            .store()
            .get(&id)
            .and_then(|found| found.tasks.get(params.task.trim()).cloned());
        let task = match by_id {
            Some(task) => task,
            None => {
                let task_id = self.resolve_owned(&id, &params.task)?.task_id;
                self.store()
                    .get(&id)
                    .and_then(|found| found.tasks.get(&task_id).cloned())
                    .ok_or_else(|| not_owned(&id, &params.task))?
            }
        };
        Ok(TaskInfo {
            messages: task.recent_messages(),
            ..self.describe(&task)
        })
    }

    pub(super) fn task_list(
        &self,
        params: CollabTaskListParams,
        peer: PeerIdentity,
    ) -> Result<CollabTaskListResult, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        let tasks: Vec<TaskRecord> = self
            .store()
            .get(&id)
            .map(|found| found.tasks.values().cloned().collect())
            .unwrap_or_default();
        Ok(CollabTaskListResult {
            tasks: tasks
                .iter()
                .filter(|task| params.include_closed || task.is_open())
                .map(|task| self.describe(task))
                .collect(),
        })
    }

    pub(super) fn inbox_post(
        &self,
        params: CollabInboxPostParams,
        peer: PeerIdentity,
    ) -> Result<MessageInfo, JsonRpcError> {
        let id = params.collaborator.as_str();
        self.require_peer_in_session(&params.session_id, peer)?;
        if self.store().get(id).is_none() {
            return Err(unknown_collaborator(id));
        }
        let (_, task_id) = self
            .task_covering(&params.session_id, Some(id))
            .ok_or_else(|| not_owned(id, params.session_id.as_str()))?;
        validate_text(&params.text)?;
        let target = OwnedTarget {
            task_id,
            session_id: params.session_id.clone(),
            is_task_session: false,
        };
        if let Some(re) = &params.re {
            self.mark_replied(id, &target, re)?;
        }
        self.store_reply(id, &target, params.text, params.re)
    }

    fn mark_replied(&self, id: &str, target: &OwnedTarget, re: &str) -> Result<(), JsonRpcError> {
        let known = self
            .store()
            .get(id)
            .and_then(|found| found.tasks.get(&target.task_id))
            .and_then(|task| task.message(re))
            .is_some_and(|m| m.info.direction == MessageDirection::ToWorker);
        if !known {
            return Err(JsonRpcError::invalid_params(format!(
                "message {re:?} was not sent to this task"
            )));
        }
        self.advance(id, target, re, Advance::to(MessageState::Replied), true)?;
        Ok(())
    }

    fn store_reply(
        &self,
        id: &str,
        target: &OwnedTarget,
        text: String,
        re: Option<String>,
    ) -> Result<MessageInfo, JsonRpcError> {
        let now = now_ms();
        let record = MessageRecord::new(
            new_id("m", now)?,
            &target.task_id,
            MessageDirection::ToCollaborator,
            None,
            re,
            now,
        );
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let task = task_of(found, id, &target.task_id)?;
        let (body, body_path) = if needs_offload(&text) {
            let path = write_inbox_file(&found.inbox_dir(), &record.info.msg_id, &text)?;
            (None, Some(path.to_string_lossy().into_owned()))
        } else {
            (Some(text), None)
        };
        let draft = EventDraft {
            task_id: Some(target.task_id.clone()),
            session_id: Some(target.session_id.clone()),
            payload: CollabEventPayload::Message {
                message: record.info.clone(),
                body,
                body_path,
            },
        };
        let event = found.append(draft, now).map_err(storage_error)?;
        let info = record.info.clone();
        found
            .save_task(task.with_message(MessageRecord {
                event_seq: Some(event.seq),
                ..record
            }))
            .map_err(storage_error)?;
        Ok(info)
    }

    pub(super) async fn result_submit(
        &self,
        params: CollabResultSubmitParams,
        peer: PeerIdentity,
    ) -> Result<TaskResult, JsonRpcError> {
        self.require_peer_in_session(&params.session_id, peer)?;
        let session_id = params.session_id.clone();
        let (id, task_id) = self
            .task_covering(&session_id, None)
            .ok_or_else(|| not_owned("any", session_id.as_str()))?;
        let cwd = self
            .store()
            .get(&id)
            .and_then(|found| found.tasks.get(&task_id))
            .map(|task| task.cwd.clone())
            .ok_or_else(|| not_owned(&id, session_id.as_str()))?;
        let result = {
            let task_id = task_id.clone();
            tokio::task::spawn_blocking(move || {
                build_result(&task_id, Path::new(&cwd), params, now_ms())
            })
            .await
            .map_err(|err| JsonRpcError::internal_error(err.to_string()))??
        };
        self.store_result(&id, session_id, result)
    }

    fn store_result(
        &self,
        id: &str,
        session_id: SessionId,
        result: TaskResult,
    ) -> Result<TaskResult, JsonRpcError> {
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let task = task_of(found, id, &result.task_id)?;
        let draft = EventDraft {
            task_id: Some(result.task_id.clone()),
            session_id: Some(session_id),
            payload: CollabEventPayload::Result {
                result: result.clone(),
            },
        };
        found
            .save_task(TaskRecord {
                last_result: Some(result.clone()),
                ..task
            })
            .map_err(storage_error)?;
        found.append(draft, now_ms()).map_err(storage_error)?;
        Ok(result)
    }
}

fn task_of(found: &Collaborator, id: &str, task_id: &str) -> Result<TaskRecord, JsonRpcError> {
    found
        .tasks
        .get(task_id)
        .cloned()
        .ok_or_else(|| not_owned(id, task_id))
}

fn state_for_error(err: &JsonRpcError) -> MessageState {
    match err.code {
        error_code::SESSION_NOT_FOUND | error_code::SESSION_ALREADY_EXITED => {
            MessageState::Cancelled
        }
        _ => MessageState::TimedOut,
    }
}

fn write_inbox_file(dir: &Path, msg_id: &str, text: &str) -> Result<PathBuf, JsonRpcError> {
    let path = dir.join(format!("{msg_id}.md"));
    write_bytes_atomic(&path, text.as_bytes()).map_err(storage_error)?;
    prune_message_dir(
        dir,
        SystemTime::now(),
        limits::RETENTION_EVENTS,
        Duration::from_secs(limits::RETENTION_DAYS * 24 * 60 * 60),
    );
    Ok(path)
}

pub(super) fn validate_text(text: &str) -> Result<(), JsonRpcError> {
    if text.trim().is_empty() {
        return Err(JsonRpcError::invalid_params("text must not be empty"));
    }
    if text.len() > limits::TEXT_MAX_BYTES {
        return Err(JsonRpcError::invalid_params(format!(
            "text is {} bytes; the limit is {}",
            text.len(),
            limits::TEXT_MAX_BYTES
        )));
    }
    Ok(())
}

pub(super) fn validate_client_id(field: &str, value: Option<&str>) -> Result<(), JsonRpcError> {
    let valid = value.is_none_or(|raw| {
        !raw.trim().is_empty()
            && raw.chars().count() <= CLIENT_ID_MAX_CHARS
            && !raw.chars().any(char::is_control)
    });
    if valid {
        Ok(())
    } else {
        Err(JsonRpcError::invalid_params(format!(
            "{field} must be 1 to {CLIENT_ID_MAX_CHARS} printable characters"
        )))
    }
}

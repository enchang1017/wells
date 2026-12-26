use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use wells_protocol::collab::{
    CollabCloseParams, CollabCloseResult, CollabDispatchParams, CollabEventPayload,
    MessageDirection, TaskInfo, collab_error,
};
use wells_protocol::{
    AgentKind, JsonRpcError, SessionId, SessionInfo, SessionRemoveParams, SessionSpawnParams,
};

use super::auth::{canonical_dir, cwd_within_roots};
use super::events::EventDraft;
use super::mailbox::{validate_client_id, validate_text};
use super::messages::{LAUNCH_ARGUMENT_REASON, MessageRecord, collab_envelope};
use super::store::{SCHEMA_VERSION, TaskRecord};
use super::{CollabService, PeerIdentity, new_id, now_ms, storage_error, unknown_collaborator};
use crate::adapters::AgentRegistry;
use crate::discover::OWNER_LABEL;
use crate::message::{needs_offload, offload_summary, render_envelope};
use crate::message_store::write_message_file;

pub const TASK_LABEL: &str = "wells.task";

struct LaunchPlan {
    agent: AgentKind,
    command: Vec<String>,
    first_message: Option<MessageRecord>,
}

impl CollabService {
    pub(super) async fn dispatch(
        self: &Arc<Self>,
        params: CollabDispatchParams,
        peer: PeerIdentity,
    ) -> Result<TaskInfo, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        validate_client_id("client_task_id", params.client_task_id.as_deref())?;
        if let Some(text) = &params.message {
            validate_text(text)?;
        }
        let _turn = self.dispatch_turn.lock().await;
        if let Some(existing) = self.task_for_client_id(&id, params.client_task_id.as_deref()) {
            return Ok(TaskInfo {
                messages: existing.recent_messages(),
                ..self.describe(&existing)
            });
        }
        let cwd = self.allowed_cwd(&id, &params.cwd)?;
        let task_id = new_id("k", now_ms())?;
        let plan = self.plan_launch(&id, &task_id, &params, &AgentRegistry::load_default())?;
        let session = self
            .sessions
            .spawn(SessionSpawnParams {
                name: Some(params.name.clone()),
                command: plan.command.clone(),
                cwd: Some(cwd.clone()),
                agent_kind: Some(plan.agent.clone()),
                labels: BTreeMap::from([
                    (OWNER_LABEL.to_owned(), format!("collab:{id}")),
                    (TASK_LABEL.to_owned(), task_id.clone()),
                ]),
                ..SessionSpawnParams::default()
            })?
            .session;
        let task = new_task(&id, task_id, cwd, params.client_task_id, plan, &session);
        if let Err(err) = self.record_task(&id, &task, &session) {
            self.end_session(&session.id).await?;
            return Err(err);
        }
        self.reconcile_task(&id, &task.task_id);
        Ok(TaskInfo {
            messages: task.recent_messages(),
            ..task.info(Some(&session))
        })
    }

    fn task_for_client_id(&self, id: &str, client_id: Option<&str>) -> Option<TaskRecord> {
        let client_id = client_id?;
        self.store()
            .get(id)?
            .tasks
            .values()
            .find(|task| task.client_task_id.as_deref() == Some(client_id))
            .cloned()
    }

    fn allowed_cwd(&self, id: &str, raw: &str) -> Result<String, JsonRpcError> {
        let roots = self
            .store()
            .get(id)
            .ok_or_else(|| unknown_collaborator(id))?
            .record
            .roots
            .clone();
        let cwd = canonical_dir(Path::new(raw)).map_err(JsonRpcError::invalid_params)?;
        cwd_within_roots(&cwd, &roots)
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|err| JsonRpcError::new(collab_error::OUTSIDE_ROOTS, err))
    }

    fn plan_launch(
        &self,
        id: &str,
        task_id: &str,
        params: &CollabDispatchParams,
        registry: &AgentRegistry,
    ) -> Result<LaunchPlan, JsonRpcError> {
        let (agent, binary) = allowed_agent(&params.agent, registry)?;
        let Some(text) = &params.message else {
            return Ok(LaunchPlan {
                agent,
                command: vec![binary],
                first_message: None,
            });
        };
        let now = now_ms();
        let msg_id = new_id("m", now)?;
        let envelope = collab_envelope(id, &msg_id);
        let body = if needs_offload(text) {
            let path = write_message_file(&self.state_dir, task_id, &envelope.from, now, text)
                .map_err(storage_error)?;
            offload_summary(text, &path.to_string_lossy())
        } else {
            text.clone()
        };
        let record =
            MessageRecord::new(msg_id, task_id, MessageDirection::ToWorker, None, None, now);
        Ok(LaunchPlan {
            agent,
            command: vec![binary, render_envelope(&envelope, &body)],
            first_message: Some(record.with_reason(LAUNCH_ARGUMENT_REASON)),
        })
    }

    fn record_task(
        &self,
        id: &str,
        task: &TaskRecord,
        session: &SessionInfo,
    ) -> Result<(), JsonRpcError> {
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        found.save_task(task.clone()).map_err(storage_error)?;
        let draft = EventDraft {
            task_id: Some(task.task_id.clone()),
            session_id: Some(task.session_id.clone()),
            payload: CollabEventPayload::TaskStarted {
                task: task.info(Some(session)),
            },
        };
        let appended = found.append(draft, now_ms());
        if let Err(err) = appended {
            let abandoned = TaskRecord {
                closed_at_ms: Some(now_ms()),
                ..task.clone()
            };
            found.save_task(abandoned).map_err(storage_error)?;
            return Err(storage_error(err));
        }
        Ok(())
    }

    pub(super) async fn close(
        &self,
        params: CollabCloseParams,
        peer: PeerIdentity,
    ) -> Result<CollabCloseResult, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        let target = self.resolve_owned(&id, &params.task)?;
        if !target.is_task_session {
            let (killed, removed) = self.end_session(&target.session_id).await?;
            return Ok(CollabCloseResult {
                task_id: target.task_id,
                session_id: target.session_id,
                killed,
                removed,
            });
        }
        self.set_closing(&id, &target.task_id, true)?;
        let ended = self.end_session(&target.session_id).await;
        let finished =
            ended.and_then(|(killed, removed)| self.finish_task(&id, &target, killed, removed));
        self.set_closing(&id, &target.task_id, false)?;
        finished
    }

    fn set_closing(&self, id: &str, task_id: &str, closing: bool) -> Result<(), JsonRpcError> {
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        if !closing {
            found.closing.remove(task_id);
        } else if !found.closing.insert(task_id.to_owned()) {
            return Err(JsonRpcError::new(
                collab_error::NOT_OWNED,
                format!("task {task_id} is already being closed"),
            ));
        }
        Ok(())
    }

    fn finish_task(
        &self,
        id: &str,
        target: &super::OwnedTarget,
        killed: bool,
        removed: bool,
    ) -> Result<CollabCloseResult, JsonRpcError> {
        let now = now_ms();
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let task = found
            .tasks
            .get(&target.task_id)
            .cloned()
            .ok_or_else(|| super::not_owned(id, &target.task_id))?;
        found
            .save_task(TaskRecord {
                closed_at_ms: Some(now),
                ..task
            })
            .map_err(storage_error)?;
        let draft = EventDraft {
            task_id: Some(target.task_id.clone()),
            session_id: Some(target.session_id.clone()),
            payload: CollabEventPayload::TaskClosed { killed, removed },
        };
        found.append(draft, now).map_err(storage_error)?;
        Ok(CollabCloseResult {
            task_id: target.task_id.clone(),
            session_id: target.session_id.clone(),
            killed,
            removed,
        })
    }

    async fn end_session(&self, session_id: &SessionId) -> Result<(bool, bool), JsonRpcError> {
        let Ok(found) = self.sessions.get(session_id.as_str()) else {
            return Ok((false, false));
        };
        if found.session.id != *session_id {
            return Ok((false, false));
        }
        let killed = !found.session.process.is_exited();
        let removed = self
            .sessions
            .remove(SessionRemoveParams {
                target: session_id.as_str().to_owned(),
                force: true,
            })
            .await?
            .removed;
        Ok((killed, removed))
    }
}

fn new_task(
    owner: &str,
    task_id: String,
    cwd: String,
    client_task_id: Option<String>,
    plan: LaunchPlan,
    session: &SessionInfo,
) -> TaskRecord {
    TaskRecord {
        schema_version: SCHEMA_VERSION,
        task_id,
        owner: owner.to_owned(),
        session_id: session.id.clone(),
        address: session.address.clone(),
        name: session.name.clone().unwrap_or_default(),
        cwd,
        agent: plan.agent.as_str().to_owned(),
        client_task_id,
        created_at_ms: now_ms(),
        closed_at_ms: None,
        last_status: None,
        last_result: None,
        status_keys: Vec::new(),
        messages: plan.first_message.into_iter().collect(),
    }
}

fn allowed_agent(raw: &str, registry: &AgentRegistry) -> Result<(AgentKind, String), JsonRpcError> {
    let refused = || {
        JsonRpcError::new(
            collab_error::AGENT_NOT_ALLOWED,
            format!("agent {raw:?} is not a registered coding agent"),
        )
    };
    let kind: AgentKind = raw.parse().map_err(|_| refused())?;
    let adapter = registry.get(&kind).ok_or_else(refused)?;
    let binary = Path::new(&adapter.cli_binary)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let runs_a_shell = registry
        .get(&AgentKind::Shell)
        .is_some_and(|shell| shell.matches_binary(&binary));
    if kind == AgentKind::Shell || runs_a_shell || binary.is_empty() {
        return Err(refused());
    }
    Ok((kind, adapter.cli_binary.clone()))
}

#[cfg(test)]
#[path = "tests_dispatch.rs"]
mod tests;

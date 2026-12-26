pub mod auth;
mod dispatch;
pub mod events;
mod feed;
mod listener;
mod mailbox;
pub mod messages;
pub mod peer;
mod registry;
pub mod results;
pub mod scope;
pub mod store;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use wells_protocol::collab::{
    CollabAuthed, CollabListParams, CollabListResult, TaskInfo, collab_error, collab_method,
};
use wells_protocol::{JsonRpcError, JsonRpcRequest, SessionId, SessionInfo, SessionListParams};

use crate::error::CoreError;
use crate::session::SessionManager;

pub use feed::{FollowSpec, stream_collab_events};
pub use listener::spawn_collab_listener;
pub use peer::PeerIdentity;

use auth::{generate_token, token_matches};
use peer::{managed_group_of, process_ids};
use scope::owning_task;
use store::{BoundSession, CollabStore, Collaborator, TaskRecord};

const ID_SUFFIX_CHARS: usize = 8;

pub enum CollabReply {
    Value(Value),
    Follow(Value, FollowSpec),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedTarget {
    task_id: String,
    session_id: SessionId,
    is_task_session: bool,
}

pub struct CollabService {
    state_dir: PathBuf,
    sessions: Arc<SessionManager>,
    store: Mutex<CollabStore>,
    dispatch_turn: tokio::sync::Mutex<()>,
}

impl CollabService {
    pub fn open(state_dir: &Path, sessions: Arc<SessionManager>) -> Result<Self, CoreError> {
        Ok(Self {
            state_dir: state_dir.to_path_buf(),
            sessions,
            store: Mutex::new(CollabStore::open(state_dir, now_ms())?),
            dispatch_turn: tokio::sync::Mutex::new(()),
        })
    }

    pub async fn handle(
        self: &Arc<Self>,
        req: &JsonRpcRequest,
        peer: Option<PeerIdentity>,
    ) -> Result<CollabReply, JsonRpcError> {
        let peer = require_same_user(peer, crate::paths::current_uid())?;
        match req.method.as_str() {
            collab_method::REGISTER => reply(&self.register(parse(req)?, peer)?),
            collab_method::LIST => {
                parse::<CollabListParams>(req)?;
                reply(&self.list())
            }
            collab_method::DISPATCH => reply(&self.dispatch(parse(req)?, peer).await?),
            collab_method::SEND => reply(&self.send(parse(req)?, peer).await?),
            collab_method::READ => reply(&self.read(parse(req)?, peer)?),
            collab_method::TASK_GET => reply(&self.task_get(parse(req)?, peer)?),
            collab_method::TASK_LIST => reply(&self.task_list(parse(req)?, peer)?),
            collab_method::CLOSE => reply(&self.close(parse(req)?, peer).await?),
            collab_method::EVENTS => self.events(parse(req)?, peer).await,
            collab_method::ACK => reply(&self.ack(parse(req)?, peer)?),
            collab_method::INBOX_POST => reply(&self.inbox_post(parse(req)?, peer)?),
            collab_method::RESULT_SUBMIT => reply(&self.result_submit(parse(req)?, peer).await?),
            unknown => Err(JsonRpcError::method_not_found(unknown)),
        }
    }

    fn store(&self) -> MutexGuard<'_, CollabStore> {
        self.store.lock().expect("collab store mutex poisoned")
    }

    fn list(&self) -> CollabListResult {
        CollabListResult {
            collaborators: self.store().iter().map(Collaborator::info).collect(),
        }
    }

    fn authorize(
        &self,
        params: &impl CollabAuthed,
        peer: PeerIdentity,
    ) -> Result<String, JsonRpcError> {
        let auth = params.auth();
        let bound = {
            let store = self.store();
            let found = store
                .get(&auth.as_id)
                .ok_or_else(|| unknown_collaborator(&auth.as_id))?;
            if !token_matches(&auth.token, &found.record.token_sha256) {
                return Err(JsonRpcError::new(
                    collab_error::BAD_TOKEN,
                    format!("the token does not belong to collaborator {}", auth.as_id),
                ));
            }
            found.record.bound.clone()
        };
        self.reject_managed_caller(peer, bound.as_ref())?;
        Ok(auth.as_id)
    }

    fn reject_managed_caller(
        &self,
        peer: PeerIdentity,
        bound: Option<&BoundSession>,
    ) -> Result<(), JsonRpcError> {
        if process_ids(peer.pid).is_none() {
            return Err(JsonRpcError::new(
                collab_error::CALL_FROM_SESSION,
                "cannot identify the calling process",
            ));
        }
        let live = self.live_groups();
        let groups: Vec<u32> = live.iter().map(|(_, pgid)| *pgid).collect();
        let Some(group) = managed_group_of(peer.pid, &groups, process_ids) else {
            return Ok(());
        };
        let is_bound = bound.is_some_and(|bound| {
            bound.pgid == group
                && live
                    .iter()
                    .any(|(id, pgid)| *id == bound.session_id && *pgid == group)
        });
        if is_bound {
            return Ok(());
        }
        Err(JsonRpcError::new(
            collab_error::CALL_FROM_SESSION,
            "collaborator commands cannot be called from inside a Wells session",
        ))
    }

    fn live_groups(&self) -> Vec<(SessionId, u32)> {
        self.sessions
            .list(SessionListParams {
                include_exited: false,
            })
            .sessions
            .into_iter()
            .filter_map(|info| info.process.pid().map(|pid| (info.id, pid)))
            .filter(|(_, pid)| *pid > 1)
            .collect()
    }

    fn all_sessions(&self) -> Vec<SessionInfo> {
        self.sessions.list(SessionListParams::default()).sessions
    }

    fn require_peer_in_session(
        &self,
        session_id: &SessionId,
        peer: PeerIdentity,
    ) -> Result<(), JsonRpcError> {
        let group = self
            .live_groups()
            .into_iter()
            .find(|(id, _)| id == session_id)
            .map(|(_, pgid)| pgid);
        let belongs = group
            .is_some_and(|pgid| managed_group_of(peer.pid, &[pgid], process_ids) == Some(pgid));
        if belongs {
            return Ok(());
        }
        Err(JsonRpcError::new(
            collab_error::SESSION_MISMATCH,
            format!("the caller is not running inside session {session_id}"),
        ))
    }

    fn task_covering(
        &self,
        session_id: &SessionId,
        collaborator: Option<&str>,
    ) -> Option<(String, String)> {
        let sessions = self.all_sessions();
        let parents: HashMap<&str, &str> = sessions
            .iter()
            .filter_map(|info| {
                let parent = info.meta.parent_session_id.as_ref()?;
                Some((info.id.as_str(), parent.as_str()))
            })
            .collect();
        let store = self.store();
        let tasks: HashMap<&str, &TaskRecord> = store
            .iter()
            .filter(|c| collaborator.is_none_or(|id| id == c.record.id))
            .flat_map(Collaborator::open_tasks)
            .map(|task| (task.session_id.as_str(), task))
            .collect();
        let task_id = owning_task(
            session_id.as_str(),
            |id| parents.get(id).copied(),
            |id| tasks.get(id).map(|task| task.task_id.as_str()),
        )?;
        tasks
            .values()
            .find(|task| task.task_id == task_id)
            .map(|task| (task.owner.clone(), task.task_id.clone()))
    }

    fn resolve_owned(&self, id: &str, target: &str) -> Result<OwnedTarget, JsonRpcError> {
        let target = target.trim();
        if let Some(found) = self.resolve_own_task(id, target)? {
            return Ok(found);
        }
        let session_id = self.sessions.resolve_target(target)?;
        let (_, task_id) = self
            .task_covering(&session_id, Some(id))
            .ok_or_else(|| not_owned(id, target))?;
        let is_task_session = self
            .store()
            .get(id)
            .and_then(|c| c.tasks.get(&task_id))
            .is_some_and(|task| task.session_id == session_id);
        Ok(OwnedTarget {
            task_id,
            session_id,
            is_task_session,
        })
    }

    fn resolve_own_task(
        &self,
        id: &str,
        target: &str,
    ) -> Result<Option<OwnedTarget>, JsonRpcError> {
        let store = self.store();
        let found = store.get(id).ok_or_else(|| unknown_collaborator(id))?;
        if found
            .tasks
            .get(target)
            .is_some_and(|task| !task.is_open() || found.closing.contains(target))
        {
            return Err(JsonRpcError::new(
                collab_error::NOT_OWNED,
                format!("task {target} is closed"),
            ));
        }
        Ok(found
            .open_tasks()
            .find(|task| {
                task.task_id == target
                    || task.session_id.as_str() == target
                    || task.address.as_deref() == Some(target)
                    || task.name == target
            })
            .map(|task| OwnedTarget {
                task_id: task.task_id.clone(),
                session_id: task.session_id.clone(),
                is_task_session: true,
            }))
    }

    fn describe(&self, task: &TaskRecord) -> TaskInfo {
        let session = self.sessions.get(task.session_id.as_str()).ok();
        task.info(
            session
                .map(|found| found.session)
                .filter(|info| info.id == task.session_id)
                .as_ref(),
        )
    }
}

fn require_same_user(
    peer: Option<PeerIdentity>,
    own_euid: u32,
) -> Result<PeerIdentity, JsonRpcError> {
    let peer = peer.ok_or_else(|| {
        JsonRpcError::invalid_request("cannot identify the caller of a collaborator method")
    })?;
    if peer.euid != own_euid {
        return Err(JsonRpcError::invalid_request(
            "collaborator methods only accept callers of the same user",
        ));
    }
    Ok(peer)
}

fn parse<P: DeserializeOwned>(req: &JsonRpcRequest) -> Result<P, JsonRpcError> {
    req.parse_params().map_err(|err| err.to_jsonrpc_error())
}

fn reply<R: Serialize>(result: &R) -> Result<CollabReply, JsonRpcError> {
    to_value(result).map(CollabReply::Value)
}

fn to_value<R: Serialize>(result: &R) -> Result<Value, JsonRpcError> {
    serde_json::to_value(result).map_err(|err| JsonRpcError::internal_error(err.to_string()))
}

fn storage_error(err: CoreError) -> JsonRpcError {
    JsonRpcError::internal_error(format!("collaborator storage failed: {err}"))
}

fn unknown_collaborator(id: &str) -> JsonRpcError {
    JsonRpcError::new(
        collab_error::UNKNOWN_COLLABORATOR,
        format!("collaborator {id:?} is not registered"),
    )
}

fn not_owned(id: &str, target: &str) -> JsonRpcError {
    JsonRpcError::new(
        collab_error::NOT_OWNED,
        format!("{target:?} does not belong to an open task of collaborator {id}"),
    )
}

fn new_id(prefix: &str, now_ms: u64) -> Result<String, JsonRpcError> {
    let token = generate_token().map_err(storage_error)?;
    Ok(format!("{prefix}-{now_ms}-{}", &token[..ID_SUFFIX_CHARS]))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
#[path = "tests_service.rs"]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use wells_protocol::collab::{
    CollabEvent, CollaboratorInfo, MessageInfo, StatusEventState, TaskInfo, TaskResult, TaskState,
    limits, validate_collaborator_id,
};
use wells_protocol::{SessionId, SessionInfo};

use super::events::{EventDraft, EventLog, MAX_EVENT_AGE_MS};
use super::messages::MessageRecord;
use super::scope::task_state;
use crate::error::CoreError;
use crate::statefile::{read_json, write_bytes_atomic, write_json_atomic};

pub const COLLAB_DIR: &str = "collab";
pub const TOKEN_FILE: &str = "token";
pub const SCHEMA_VERSION: u32 = 1;

const RECORD_FILE: &str = "collaborator.json";
const EVENTS_FILE: &str = "events.jsonl";
const TASKS_DIR: &str = "tasks";
const INBOX_DIR: &str = "inbox";
const STORED_MESSAGES_MAX: usize = 500;
const STATUS_KEYS_MAX: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundSession {
    pub session_id: SessionId,
    pub pgid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollaboratorRecord {
    pub schema_version: u32,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    pub roots: Vec<PathBuf>,
    pub token_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<BoundSession>,
    pub created_at_ms: u64,
    #[serde(default)]
    pub acked_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub schema_version: u32,
    pub task_id: String,
    pub owner: String,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub name: String,
    pub cwd: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_task_id: Option<String>,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<StatusEventState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<TaskResult>,
    #[serde(default)]
    pub status_keys: Vec<String>,
    #[serde(default)]
    pub messages: Vec<MessageRecord>,
}

impl TaskRecord {
    pub fn is_open(&self) -> bool {
        self.closed_at_ms.is_none()
    }

    pub fn message(&self, msg_id: &str) -> Option<&MessageRecord> {
        self.messages.iter().find(|m| m.info.msg_id == msg_id)
    }

    pub fn with_message(&self, message: MessageRecord) -> Self {
        let overflow = (self.messages.len() + 1).saturating_sub(STORED_MESSAGES_MAX);
        Self {
            messages: self
                .messages
                .iter()
                .skip(overflow)
                .cloned()
                .chain([message])
                .collect(),
            ..self.clone()
        }
    }

    pub fn with_replaced_message(&self, message: MessageRecord) -> Self {
        Self {
            messages: self
                .messages
                .iter()
                .map(|m| {
                    if m.info.msg_id == message.info.msg_id {
                        message.clone()
                    } else {
                        m.clone()
                    }
                })
                .collect(),
            ..self.clone()
        }
    }

    pub fn with_status(&self, state: StatusEventState, key: String) -> Self {
        let overflow = (self.status_keys.len() + 1).saturating_sub(STATUS_KEYS_MAX);
        Self {
            last_status: Some(state),
            status_keys: self
                .status_keys
                .iter()
                .skip(overflow)
                .cloned()
                .chain([key])
                .collect(),
            ..self.clone()
        }
    }

    pub fn info(&self, session: Option<&SessionInfo>) -> TaskInfo {
        TaskInfo {
            task_id: self.task_id.clone(),
            owner: self.owner.clone(),
            session_id: self.session_id.clone(),
            address: self.address.clone(),
            name: self.name.clone(),
            cwd: self.cwd.clone(),
            agent: self.agent.clone(),
            state: if self.is_open() {
                task_state(session, self.last_status)
            } else {
                TaskState::Closed
            },
            client_task_id: self.client_task_id.clone(),
            created_at_ms: self.created_at_ms,
            last_result: self.last_result.clone(),
            messages: Vec::new(),
        }
    }

    pub fn recent_messages(&self) -> Vec<MessageInfo> {
        let skip = self
            .messages
            .len()
            .saturating_sub(limits::TASK_MESSAGES_MAX);
        self.messages
            .iter()
            .skip(skip)
            .map(|m| m.info.clone())
            .collect()
    }
}

pub struct Collaborator {
    dir: PathBuf,
    pub record: CollaboratorRecord,
    pub tasks: BTreeMap<String, TaskRecord>,
    pub closing: HashSet<String>,
    pub log: EventLog,
    latest: watch::Sender<u64>,
}

impl Collaborator {
    fn load(dir: PathBuf, record: CollaboratorRecord, now_ms: u64) -> Result<Self, CoreError> {
        for part in [dir.clone(), dir.join(TASKS_DIR), dir.join(INBOX_DIR)] {
            create_private_dir(&part)?;
        }
        let log = EventLog::open(&record.id, dir.join(EVENTS_FILE), now_ms)?;
        let tasks = load_tasks(&dir.join(TASKS_DIR), now_ms)?;
        let latest = watch::Sender::new(log.last_seq());
        Ok(Self {
            dir,
            record,
            tasks,
            closing: HashSet::new(),
            log,
            latest,
        })
    }

    pub fn info(&self) -> CollaboratorInfo {
        CollaboratorInfo {
            id: self.record.id.clone(),
            display: self.record.display.clone(),
            roots: self
                .record
                .roots
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
            bound_session_id: self.record.bound.as_ref().map(|b| b.session_id.clone()),
            created_at_ms: self.record.created_at_ms,
            open_tasks: self.open_tasks().count(),
            latest_seq: self.log.last_seq(),
            acked_seq: self.record.acked_seq,
        }
    }

    pub fn open_tasks(&self) -> impl Iterator<Item = &TaskRecord> {
        self.tasks
            .values()
            .filter(|task| task.is_open() && !self.closing.contains(&task.task_id))
    }

    pub fn save_record(&mut self, record: CollaboratorRecord) -> Result<(), CoreError> {
        write_json_atomic(&self.dir.join(RECORD_FILE), &record)?;
        self.record = record;
        Ok(())
    }

    pub fn save_task(&mut self, task: TaskRecord) -> Result<(), CoreError> {
        let path = self
            .dir
            .join(TASKS_DIR)
            .join(format!("{}.json", task.task_id));
        write_json_atomic(&path, &task)?;
        self.tasks.insert(task.task_id.clone(), task);
        Ok(())
    }

    pub fn append(&mut self, draft: EventDraft, now_ms: u64) -> Result<CollabEvent, CoreError> {
        let event = self.log.append(draft, now_ms)?;
        self.latest.send_replace(event.seq);
        Ok(event)
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.latest.subscribe()
    }

    pub fn wake_followers(&self) {
        self.latest.send_replace(self.log.last_seq());
    }

    pub fn inbox_dir(&self) -> PathBuf {
        self.dir.join(INBOX_DIR)
    }
}

pub struct CollabStore {
    root: PathBuf,
    collaborators: BTreeMap<String, Collaborator>,
}

impl CollabStore {
    pub fn open(state_dir: &Path, now_ms: u64) -> Result<Self, CoreError> {
        let root = state_dir.join(COLLAB_DIR);
        create_private_dir(&root)?;
        let mut collaborators = BTreeMap::new();
        for entry in fs::read_dir(&root)? {
            let dir = entry?.path();
            let Some(id) = collaborator_id_of(&dir) else {
                continue;
            };
            match load_collaborator(dir.clone(), &id, now_ms) {
                Ok(Some(found)) => {
                    collaborators.insert(id, found);
                }
                Ok(None) => {}
                Err(err) => eprintln!("wells: cannot load collaborator {dir:?}: {err}"),
            }
        }
        Ok(Self {
            root,
            collaborators,
        })
    }

    pub fn get(&self, id: &str) -> Option<&Collaborator> {
        self.collaborators.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Collaborator> {
        self.collaborators.get_mut(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Collaborator> {
        self.collaborators.values()
    }

    pub fn ids(&self) -> Vec<String> {
        self.collaborators.keys().cloned().collect()
    }

    pub fn is_registered(&self, id: &str) -> bool {
        self.collaborators.contains_key(id) || self.root.join(id).join(RECORD_FILE).exists()
    }

    pub fn token_path(&self, id: &str) -> PathBuf {
        self.root.join(id).join(TOKEN_FILE)
    }

    pub fn register(
        &mut self,
        record: CollaboratorRecord,
        token: &str,
        now_ms: u64,
    ) -> Result<CollaboratorInfo, CoreError> {
        let id = record.id.clone();
        if !self.collaborators.contains_key(&id) {
            let fresh = Collaborator::load(self.root.join(&id), record.clone(), now_ms)?;
            self.collaborators.insert(id.clone(), fresh);
        }
        let token_path = self.token_path(&id);
        let found = self
            .collaborators
            .get_mut(&id)
            .expect("collaborator was just inserted");
        write_bytes_atomic(&token_path, format!("{token}\n").as_bytes())?;
        found.save_record(record)?;
        found.wake_followers();
        Ok(found.info())
    }
}

fn collaborator_id_of(dir: &Path) -> Option<String> {
    let id = dir.file_name()?.to_str()?;
    (dir.is_dir() && validate_collaborator_id(id).is_ok()).then(|| id.to_owned())
}

fn load_collaborator(
    dir: PathBuf,
    id: &str,
    now_ms: u64,
) -> Result<Option<Collaborator>, CoreError> {
    let path = dir.join(RECORD_FILE);
    let Some(record) = read_json::<CollaboratorRecord>(&path)? else {
        return Ok(None);
    };
    if record.id != id || record.schema_version != SCHEMA_VERSION {
        return Err(CoreError::InvalidStateFile {
            path,
            detail: "unexpected collaborator id or schema version".to_owned(),
        });
    }
    Collaborator::load(dir, record, now_ms).map(Some)
}

fn load_tasks(dir: &Path, now_ms: u64) -> Result<BTreeMap<String, TaskRecord>, CoreError> {
    let cutoff = now_ms.saturating_sub(MAX_EVENT_AGE_MS);
    let mut tasks = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        match read_json::<TaskRecord>(&path) {
            Ok(Some(task)) if task.closed_at_ms.is_some_and(|at| at < cutoff) => {
                if let Err(err) = fs::remove_file(&path) {
                    eprintln!("wells: cannot remove expired task {path:?}: {err}");
                }
            }
            Ok(Some(task)) => {
                tasks.insert(task.task_id.clone(), task);
            }
            Ok(None) => {}
            Err(err) => eprintln!("wells: cannot load collaborator task {path:?}: {err}"),
        }
    }
    Ok(tasks)
}

fn create_private_dir(dir: &Path) -> Result<(), CoreError> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(test)]
#[path = "tests_store.rs"]
mod tests;

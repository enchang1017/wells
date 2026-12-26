use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::types::SessionId;

pub mod collab_method {
    pub const REGISTER: &str = "collab.register";
    pub const LIST: &str = "collab.list";
    pub const DISPATCH: &str = "collab.dispatch";
    pub const SEND: &str = "collab.send";
    pub const READ: &str = "collab.read";
    pub const TASK_GET: &str = "collab.task_get";
    pub const TASK_LIST: &str = "collab.task_list";
    pub const CLOSE: &str = "collab.close";
    pub const EVENTS: &str = "collab.events";
    pub const ACK: &str = "collab.ack";
    pub const INBOX_POST: &str = "collab.inbox_post";
    pub const RESULT_SUBMIT: &str = "collab.result_submit";
}

pub const COLLAB_EVENT_NOTIFICATION: &str = "collab.event";

pub const ALL_COLLAB_METHODS: [&str; 12] = [
    collab_method::REGISTER,
    collab_method::LIST,
    collab_method::DISPATCH,
    collab_method::SEND,
    collab_method::READ,
    collab_method::TASK_GET,
    collab_method::TASK_LIST,
    collab_method::CLOSE,
    collab_method::EVENTS,
    collab_method::ACK,
    collab_method::INBOX_POST,
    collab_method::RESULT_SUBMIT,
];

pub mod collab_error {
    pub const CALL_FROM_SESSION: i32 = -32010;
    pub const NOT_OWNED: i32 = -32011;
    pub const UNKNOWN_COLLABORATOR: i32 = -32012;
    pub const BAD_TOKEN: i32 = -32013;
    pub const OUTSIDE_ROOTS: i32 = -32014;
    pub const AGENT_NOT_ALLOWED: i32 = -32015;
    pub const INVALID_RESULT: i32 = -32016;
    pub const SESSION_MISMATCH: i32 = -32017;
}

pub mod limits {
    pub const ID_MAX: usize = 48;
    pub const RESERVED_IDS: [&str; 2] = ["user", "wells"];
    pub const RESERVED_ID_PREFIX: &str = "wells-";
    pub const TEXT_MAX_BYTES: usize = 65_536;
    pub const SUMMARY_MAX_CHARS: usize = 4_000;
    pub const TESTS_MAX: usize = 20;
    pub const ARTIFACTS_MAX: usize = 50;
    pub const BLOCKERS_MAX: usize = 20;
    pub const BLOCKER_MAX_CHARS: usize = 500;
    pub const READ_LINES_MAX: u32 = 500;
    pub const EVENTS_LIMIT_DEFAULT: u32 = 100;
    pub const EVENTS_LIMIT_MAX: u32 = 200;
    pub const EVENTS_WAIT_MS_MAX: u64 = 30_000;
    pub const RETENTION_EVENTS: usize = 10_000;
    pub const RETENTION_DAYS: u64 = 14;
    pub const TASK_MESSAGES_MAX: usize = 50;
}

pub fn validate_collaborator_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    let first_ok = bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !first_ok || !rest_ok || bytes.len() > limits::ID_MAX {
        return Err(format!(
            "invalid collaborator id {id:?}: use 1-{} lowercase letters, digits or '-', starting with a letter or digit",
            limits::ID_MAX
        ));
    }
    if limits::RESERVED_IDS.contains(&id) || id.starts_with(limits::RESERVED_ID_PREFIX) {
        return Err(format!("collaborator id {id:?} is reserved"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabAuth {
    #[serde(rename = "as")]
    pub as_id: String,
    pub token: String,
}

pub trait CollabAuthed {
    fn auth(&self) -> CollabAuth;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Starting,
    Working,
    NeedsYou,
    Done,
    Error,
    Exited,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDirection {
    ToWorker,
    ToCollaborator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageState {
    Accepted,
    Queued,
    Typed,
    Replied,
    TimedOut,
    BlockedRefused,
    Cancelled,
    DuplicateIgnored,
    Stored,
    Fetched,
    Acked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageInfo {
    pub msg_id: String,
    pub task_id: String,
    pub direction: MessageDirection,
    pub state: MessageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_msg_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub forwarded: Vec<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    Done,
    Blocked,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestStatus {
    Pass,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestEvidence {
    pub command: String,
    pub status: TestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskResult {
    pub task_id: String,
    pub status: ResultStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default)]
    pub tests: Vec<TestEvidence>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default)]
    pub blockers: Vec<String>,
    pub submitted_at_ms: u64,
    pub self_reported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub task_id: String,
    pub owner: String,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub name: String,
    pub cwd: String,
    pub agent: String,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_task_id: Option<String>,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<TaskResult>,
    #[serde(default)]
    pub messages: Vec<MessageInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollaboratorInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_session_id: Option<SessionId>,
    pub created_at_ms: u64,
    pub open_tasks: usize,
    pub latest_seq: u64,
    pub acked_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventCursor {
    Seq(u64),
    Acked,
}

const ACKED_CURSOR: &str = "acked";

impl Serialize for EventCursor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Seq(seq) => serializer.serialize_u64(*seq),
            Self::Acked => serializer.serialize_str(ACKED_CURSOR),
        }
    }
}

impl<'de> Deserialize<'de> for EventCursor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Seq(u64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Seq(seq) => Ok(Self::Seq(seq)),
            Raw::Text(text) if text == ACKED_CURSOR => Ok(Self::Acked),
            Raw::Text(text) => Err(serde::de::Error::custom(format!(
                "invalid event cursor {text:?}: expected a sequence number or \"acked\""
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusEventState {
    Done,
    Error,
    NeedsYou,
    Exited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CollabEventPayload {
    TaskStarted {
        task: TaskInfo,
    },
    Status {
        state: StatusEventState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
    Delivery {
        message: MessageInfo,
    },
    Message {
        message: MessageInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body_path: Option<String>,
    },
    Result {
        result: TaskResult,
    },
    TaskClosed {
        killed: bool,
        removed: bool,
    },
    Gap {
        from_seq: u64,
        to_seq: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabEvent {
    pub seq: u64,
    pub event_id: String,
    pub ts_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(flatten)]
    pub payload: CollabEventPayload,
}

impl CollabEvent {
    pub fn event_id_for(collaborator: &str, seq: u64) -> String {
        format!("{collaborator}:{seq}")
    }

    pub fn gap(collaborator: &str, from_seq: u64, to_seq: u64, ts_ms: u64) -> Self {
        Self {
            seq: 0,
            event_id: format!("{collaborator}:gap:{from_seq}-{to_seq}"),
            ts_ms,
            task_id: None,
            session_id: None,
            payload: CollabEventPayload::Gap { from_seq, to_seq },
        }
    }

    pub fn is_gap(&self) -> bool {
        matches!(self.payload, CollabEventPayload::Gap { .. })
    }
}

macro_rules! collab_params {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            #[serde(rename = "as")]
            pub as_id: String,
            pub token: String,
            $($(#[$fmeta])* pub $field: $ty,)*
        }

        impl CollabAuthed for $name {
            fn auth(&self) -> CollabAuth {
                CollabAuth { as_id: self.as_id.clone(), token: self.token.clone() }
            }
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabRegisterParams {
    pub id: String,
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_session: Option<String>,
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabRegisterResult {
    pub collaborator: CollaboratorInfo,
    pub token_path: String,
    pub created: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabListResult {
    pub collaborators: Vec<CollaboratorInfo>,
}

collab_params!(CollabDispatchParams {
    name: String,
    cwd: String,
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_task_id: Option<String>,
});

collab_params!(CollabSendParams {
    task: String,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_msg_id: Option<String>,
});

collab_params!(CollabReadParams {
    task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lines: Option<u32>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabReadResult {
    pub task_id: String,
    pub session_id: SessionId,
    pub content: String,
    pub lines: u32,
}

collab_params!(CollabTaskGetParams { task: String });

collab_params!(CollabTaskListParams {
    #[serde(default)]
    include_closed: bool,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabTaskListResult {
    pub tasks: Vec<TaskInfo>,
}

collab_params!(CollabCloseParams { task: String });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabCloseResult {
    pub task_id: String,
    pub session_id: SessionId,
    pub killed: bool,
    pub removed: bool,
}

collab_params!(CollabEventsParams {
    since: EventCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_ms: Option<u64>,
    #[serde(default)]
    follow: bool,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabEventsResult {
    pub events: Vec<CollabEvent>,
    pub next_since: u64,
    pub acked_seq: u64,
    pub oldest_seq: u64,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabEventsSubscribed {
    pub subscribed: bool,
    pub replayed: usize,
}

collab_params!(CollabAckParams { seq: u64 });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabAckResult {
    pub acked_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabInboxPostParams {
    pub session_id: SessionId,
    pub collaborator: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabResultSubmitParams {
    pub session_id: SessionId,
    pub status: ResultStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default)]
    pub tests: Vec<TestEvidence>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
}

#[path = "collab_schema.rs"]
pub(crate) mod schema;

#[cfg(test)]
#[path = "collab_tests.rs"]
mod tests;

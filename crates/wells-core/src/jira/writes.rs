use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::client::JiraSession;
use super::http::JiraError;
use super::model::{Myself, clip_chars};

pub const COMMENT_MAX_CHARS: usize = 4000;
pub const LEDGER_MAX_ENTRIES: usize = 200;
pub const LEDGER_FILE: &str = "jira-writes.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WriteIntent {
    AssignToMe {
        key: String,
    },
    Transition {
        key: String,
        id: String,
        name: String,
        to_status: String,
    },
    Comment {
        key: String,
        body: String,
    },
}

impl WriteIntent {
    pub fn comment(key: &str, body: &str) -> Result<Self, String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("the comment is empty".to_owned());
        }
        if body.chars().count() > COMMENT_MAX_CHARS {
            return Err(format!(
                "comments are limited to {COMMENT_MAX_CHARS} characters"
            ));
        }
        Ok(Self::Comment {
            key: key.to_owned(),
            body: body.to_owned(),
        })
    }

    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::AssignToMe { key } | Self::Transition { key, .. } | Self::Comment { key, .. } => {
                key
            }
        }
    }

    #[must_use]
    pub fn preview(&self, me: Option<&str>) -> String {
        match self {
            Self::AssignToMe { key } => {
                format!("Assign {key} to {}", me.unwrap_or("you"))
            }
            Self::Transition {
                key,
                name,
                to_status,
                ..
            } => {
                format!("Move {key} with “{name}” to {to_status}")
            }
            Self::Comment { key, body } => {
                format!("Comment on {key}:\n{}", clip_chars(body, 600).0)
            }
        }
    }

    fn payload(&self) -> String {
        match self {
            Self::AssignToMe { key } => format!("assign|{key}"),
            Self::Transition { key, id, .. } => format!("transition|{key}|{id}"),
            Self::Comment { key, body } => format!("comment|{key}|{body}"),
        }
    }

    #[must_use]
    pub fn dedup_id(&self, nonce: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.payload().bytes().chain([0]).chain(nonce.bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("wells-{hash:016x}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerState {
    Pending,
    Sent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LedgerEntry {
    state: LedgerState,
    seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteLedger {
    path: Option<PathBuf>,
    entries: BTreeMap<String, LedgerEntry>,
    seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Sent,
    AlreadyDone,
}

impl WriteLedger {
    #[must_use]
    pub fn open(path: Option<&Path>) -> Self {
        let entries: BTreeMap<String, LedgerEntry> = path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let seq = entries.values().map(|e| e.seq).max().unwrap_or(0);
        Self {
            path: path.map(Path::to_path_buf),
            entries,
            seq,
        }
    }

    #[must_use]
    pub fn default_path(state_dir: &Path) -> PathBuf {
        state_dir.join(LEDGER_FILE)
    }

    #[must_use]
    pub fn state(&self, id: &str) -> Option<LedgerState> {
        self.entries.get(id).map(|e| e.state)
    }

    fn set(&mut self, id: &str, state: Option<LedgerState>) {
        match state {
            Some(state) => {
                self.seq += 1;
                self.entries.insert(
                    id.to_owned(),
                    LedgerEntry {
                        state,
                        seq: self.seq,
                    },
                );
            }
            None => {
                self.entries.remove(id);
            }
        }
        while self.entries.len() > LEDGER_MAX_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.seq)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.persist();
    }

    #[cfg(test)]
    pub(crate) fn test_set(&mut self, id: &str, state: Option<LedgerState>) {
        self.set(id, state);
    }

    fn persist(&self) {
        let Some(path) = &self.path else { return };
        if let (Some(dir), Ok(body)) = (path.parent(), serde_json::to_string(&self.entries)) {
            let _ = std::fs::create_dir_all(dir);
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, body).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}

fn already_applied(
    session: &JiraSession,
    intent: &WriteIntent,
    me: &Myself,
    id: &str,
) -> Result<bool, JiraError> {
    match intent {
        WriteIntent::AssignToMe { key } => {
            Ok(session.issue(key)?.assignee.as_deref() == Some(me.display_name.as_str()))
        }
        WriteIntent::Transition { key, to_status, .. } => {
            Ok(session.issue(key)?.status.eq_ignore_ascii_case(to_status))
        }
        WriteIntent::Comment { key, body } => session.has_comment(key, body, id),
    }
}

fn perform(
    session: &JiraSession,
    intent: &WriteIntent,
    me: &Myself,
    id: &str,
) -> Result<(), JiraError> {
    match intent {
        WriteIntent::AssignToMe { key } => session.assign(key, me),
        WriteIntent::Transition {
            key,
            id: transition,
            ..
        } => session.transition(key, transition),
        WriteIntent::Comment { key, body } => session.comment(key, body, id),
    }
}

pub fn execute_write(
    session: &JiraSession,
    ledger: &mut WriteLedger,
    intent: &WriteIntent,
    id: &str,
) -> Result<WriteOutcome, JiraError> {
    if !session.can_write() {
        return Err(JiraError::NoToken);
    }
    match ledger.state(id) {
        Some(LedgerState::Sent) => return Ok(WriteOutcome::AlreadyDone),
        Some(LedgerState::Pending) => {
            let me = session.myself()?;
            if already_applied(session, intent, &me, id)? {
                ledger.set(id, Some(LedgerState::Sent));
                return Ok(WriteOutcome::AlreadyDone);
            }
        }
        None => {}
    }
    let me = session.myself()?;
    ledger.set(id, Some(LedgerState::Pending));
    match perform(session, intent, &me, id) {
        Ok(()) => {
            ledger.set(id, Some(LedgerState::Sent));
            Ok(WriteOutcome::Sent)
        }
        Err(err) if err.is_uncertain() => Err(err),
        Err(err) => {
            ledger.set(id, None);
            Err(err)
        }
    }
}

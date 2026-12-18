use serde::{Deserialize, Serialize};

pub const INBOX_CAP: usize = 200;
const MAX_TEXT_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    NeedsYou,
    Done,
    Error,
    Exited,
    Warning,
    InputDropped,
    Info,
}

impl InboxKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Done => "Done",
            Self::Error => "Error",
            Self::Exited => "Exited",
            Self::Warning => "Warning",
            Self::InputDropped => "Input dropped",
            Self::Info => "Info",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InboxTarget {
    #[default]
    None,
    Session {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    Space {
        id: String,
    },
    Panel {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: u64,
    pub kind: InboxKind,
    pub source: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub target: InboxTarget,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default = "one")]
    pub count: u32,
    #[serde(default)]
    pub read: bool,
    pub dedupe_key: String,
}

const fn one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxDraft {
    pub kind: InboxKind,
    pub source: String,
    pub title: String,
    pub body: String,
    pub target: InboxTarget,
    pub dedupe_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Added(u64),
    Merged(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbox {
    entries: Vec<InboxEntry>,
    next_id: u64,
    cap: usize,
}

impl Default for Inbox {
    fn default() -> Self {
        Self::with_cap(INBOX_CAP)
    }
}

fn clip(text: &str) -> String {
    let single: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = single.trim();
    if trimmed.chars().count() <= MAX_TEXT_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_TEXT_CHARS).collect();
    out.push('…');
    out
}

impl Inbox {
    #[must_use]
    pub fn with_cap(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
            cap: cap.max(1),
        }
    }

    #[must_use]
    pub fn from_entries(mut entries: Vec<InboxEntry>, next_id: u64, cap: usize) -> Self {
        entries.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(b.id.cmp(&a.id)));
        let max_id = entries.iter().map(|e| e.id).max().unwrap_or(0);
        let mut inbox = Self {
            entries,
            next_id: next_id.max(max_id + 1),
            cap: cap.max(1),
        };
        inbox.enforce_cap();
        inbox
    }

    /// Entries, newest first.
    #[must_use]
    pub fn entries(&self) -> &[InboxEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn next_id(&self) -> u64 {
        self.next_id
    }

    #[must_use]
    pub fn get(&self, id: u64) -> Option<&InboxEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    #[must_use]
    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|entry| !entry.read).count()
    }

    /// Adds `draft`, or folds it into an unread entry with the same dedupe key.
    pub fn push(&mut self, draft: InboxDraft, now_ms: u64) -> PushOutcome {
        let existing = self
            .entries
            .iter()
            .position(|e| !e.read && e.dedupe_key == draft.dedupe_key);
        if let Some(index) = existing {
            let mut entry = self.entries.remove(index);
            entry.kind = draft.kind;
            entry.title = clip(&draft.title);
            entry.body = clip(&draft.body);
            entry.target = draft.target;
            entry.updated_ms = now_ms.max(entry.updated_ms);
            entry.count = entry.count.saturating_add(1);
            let id = entry.id;
            self.entries.insert(0, entry);
            return PushOutcome::Merged(id);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(
            0,
            InboxEntry {
                id,
                kind: draft.kind,
                source: clip(&draft.source),
                title: clip(&draft.title),
                body: clip(&draft.body),
                target: draft.target,
                created_ms: now_ms,
                updated_ms: now_ms,
                count: 1,
                read: false,
                dedupe_key: draft.dedupe_key,
            },
        );
        self.enforce_cap();
        PushOutcome::Added(id)
    }

    fn enforce_cap(&mut self) {
        while self.entries.len() > self.cap {
            let victim = self
                .entries
                .iter()
                .rposition(|entry| entry.read)
                .unwrap_or(self.entries.len() - 1);
            self.entries.remove(victim);
        }
    }

    pub fn mark_read(&mut self, id: u64) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id && !e.read) {
            Some(entry) => {
                entry.read = true;
                true
            }
            None => false,
        }
    }

    pub fn mark_all_read(&mut self) -> usize {
        let mut changed = 0;
        for entry in self.entries.iter_mut().filter(|e| !e.read) {
            entry.read = true;
            changed += 1;
        }
        changed
    }

    /// Marks every unread entry pointing at `target` read; returns how many changed.
    pub fn mark_target_read(&mut self, target: &InboxTarget) -> usize {
        let mut changed = 0;
        for entry in self
            .entries
            .iter_mut()
            .filter(|e| !e.read && &e.target == target)
        {
            entry.read = true;
            changed += 1;
        }
        changed
    }

    pub fn clear(&mut self) -> usize {
        let removed = self.entries.len();
        self.entries.clear();
        removed
    }
}

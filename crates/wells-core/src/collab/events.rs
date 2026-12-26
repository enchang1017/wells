use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use wells_protocol::SessionId;
use wells_protocol::collab::{CollabEvent, CollabEventPayload, limits};

use crate::error::CoreError;
use crate::statefile::write_bytes_atomic;

pub const MAX_EVENT_AGE_MS: u64 = limits::RETENTION_DAYS * 24 * 60 * 60 * 1000;

const COMPACT_TO: usize = limits::RETENTION_EVENTS - limits::RETENTION_EVENTS / 10;
const AGE_CHECK_INTERVAL_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct EventDraft {
    pub task_id: Option<String>,
    pub session_id: Option<SessionId>,
    pub payload: CollabEventPayload,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub gap: Option<(u64, u64)>,
    pub events: Vec<CollabEvent>,
}

impl Replay {
    pub fn is_empty(&self) -> bool {
        self.gap.is_none() && self.events.is_empty()
    }

    pub fn next_since(&self, since: u64) -> u64 {
        self.events
            .last()
            .map(|event| event.seq)
            .or(self.gap.map(|(_, to)| to))
            .unwrap_or(since)
    }

    pub fn into_events(self, collaborator: &str, now_ms: u64) -> Vec<CollabEvent> {
        self.gap
            .map(|(from, to)| CollabEvent::gap(collaborator, from, to, now_ms))
            .into_iter()
            .chain(self.events)
            .collect()
    }
}

pub struct EventLog {
    collaborator: String,
    path: PathBuf,
    events: VecDeque<CollabEvent>,
    next_seq: u64,
    last_age_check_ms: u64,
}

impl EventLog {
    pub fn open(collaborator: &str, path: PathBuf, now_ms: u64) -> Result<Self, CoreError> {
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err.into()),
        };
        let (events, damaged) = parse_events(&bytes);
        let next_seq = events.back().map_or(1, |event| event.seq + 1);
        let mut log = Self {
            collaborator: collaborator.to_owned(),
            path,
            events,
            next_seq,
            last_age_check_ms: now_ms,
        };
        let expired = expired_count(&log.events, now_ms);
        if damaged || expired > 0 {
            log.drop_oldest(expired)?;
        }
        Ok(log)
    }

    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }

    pub fn oldest_seq(&self) -> u64 {
        self.events.front().map_or(0, |event| event.seq)
    }

    pub fn append(&mut self, draft: EventDraft, now_ms: u64) -> Result<CollabEvent, CoreError> {
        let seq = self.next_seq;
        let event = CollabEvent {
            seq,
            event_id: CollabEvent::event_id_for(&self.collaborator, seq),
            ts_ms: now_ms,
            task_id: draft.task_id,
            session_id: draft.session_id,
            payload: draft.payload,
        };
        append_line(&self.path, &encode_line(&self.path, &event)?)?;
        self.next_seq += 1;
        self.events.push_back(event.clone());
        if let Err(err) = self.enforce_retention(now_ms) {
            eprintln!("wells: cannot compact {:?}: {err}", self.path);
        }
        Ok(event)
    }

    pub fn replay(&self, since: u64, limit: usize) -> Replay {
        let first = self.events.front().map_or(self.next_seq, |event| event.seq);
        let gap = (since.saturating_add(1) < first).then(|| (since + 1, first - 1));
        let start = self.events.partition_point(|event| event.seq <= since);
        Replay {
            gap,
            events: self
                .events
                .iter()
                .skip(start)
                .take(limit)
                .cloned()
                .collect(),
        }
    }

    pub fn count_after(&self, since: u64) -> usize {
        self.events.len() - self.events.partition_point(|event| event.seq <= since)
    }

    fn enforce_retention(&mut self, now_ms: u64) -> Result<(), CoreError> {
        let over = if self.events.len() > limits::RETENTION_EVENTS {
            self.events.len() - COMPACT_TO
        } else {
            0
        };
        let age_due = now_ms.saturating_sub(self.last_age_check_ms) >= AGE_CHECK_INTERVAL_MS;
        let expired = if age_due {
            self.last_age_check_ms = now_ms;
            expired_count(&self.events, now_ms)
        } else {
            0
        };
        match over.max(expired) {
            0 => Ok(()),
            count => self.drop_oldest(count),
        }
    }

    fn drop_oldest(&mut self, count: usize) -> Result<(), CoreError> {
        let mut encoded = Vec::new();
        for event in self.events.iter().skip(count) {
            encoded.extend_from_slice(&encode_line(&self.path, event)?);
        }
        write_bytes_atomic(&self.path, &encoded)?;
        self.events.drain(..count);
        Ok(())
    }
}

fn expired_count(events: &VecDeque<CollabEvent>, now_ms: u64) -> usize {
    let cutoff = now_ms.saturating_sub(MAX_EVENT_AGE_MS);
    events
        .iter()
        .take(events.len().saturating_sub(1))
        .take_while(|event| event.ts_ms < cutoff)
        .count()
}

fn parse_events(bytes: &[u8]) -> (VecDeque<CollabEvent>, bool) {
    let mut events: VecDeque<CollabEvent> = VecDeque::new();
    let mut damaged = !bytes.is_empty() && !bytes.ends_with(b"\n");
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let last_seq = events.back().map_or(0, |event| event.seq);
        match serde_json::from_slice::<CollabEvent>(line) {
            Ok(event) if event.seq > last_seq => events.push_back(event),
            _ => damaged = true,
        }
    }
    (events, damaged)
}

fn encode_line(path: &Path, event: &CollabEvent) -> Result<Vec<u8>, CoreError> {
    let mut line = serde_json::to_vec(event).map_err(|err| CoreError::InvalidStateFile {
        path: path.to_path_buf(),
        detail: format!("serialization failed: {err}"),
    })?;
    line.push(b'\n');
    Ok(line)
}

fn append_line(path: &Path, line: &[u8]) -> Result<(), CoreError> {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    let original_len = file.metadata()?.len();
    let written = file.write_all(line).and_then(|()| file.sync_all());
    if let Err(err) = written {
        restore_length(&file, original_len, path);
        return Err(err.into());
    }
    Ok(())
}

fn restore_length(file: &File, len: u64, path: &Path) {
    if let Err(err) = file.set_len(len) {
        eprintln!("wells: cannot roll back a partial append to {path:?}: {err}");
    }
}

#[cfg(test)]
#[path = "tests_events.rs"]
mod tests;

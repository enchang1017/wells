//! Bounded local metadata snapshots for provider-native activity observed by hooks.

use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CoreError, RuntimePaths, current_uid, write_json_atomic};

const MAX_RECORDS: usize = 64;
const MAX_METADATA_LEN: usize = 128;
const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Subagent,
    Teammate,
    Task,
}

impl ActivityKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Subagent => "Subagent",
            Self::Teammate => "Teammate",
            Self::Task => "Task",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    Running,
    Completed,
    Idle,
    Created,
}

impl ActivityState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Idle => "Idle",
            Self::Created => "Created",
        }
    }
}

/// An observed lifecycle record within a Wells PTY. Timestamps are hook observation times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeActivity {
    pub kind: ActivityKind,
    pub id: String,
    pub provider_session_id: Option<String>,
    pub role: Option<String>,
    pub model: Option<String>,
    pub state: ActivityState,
    pub started_at_ms: Option<u64>,
    pub updated_at_ms: u64,
}

/// Checks a Wells session ID before using it as a filename.
pub fn validate_activity_session_id(session_id: &str) -> Result<(), CoreError> {
    if session_id.is_empty()
        || session_id.len() > MAX_METADATA_LEN
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(CoreError::UnsafeSessionId {
            id: session_id.to_owned(),
        });
    }
    Ok(())
}

/// Accepts bounded identifier tokens, including Claude plugin-scoped agent types.
pub fn activity_metadata(raw: &str) -> Option<&str> {
    (!raw.is_empty()
        && raw.len() <= MAX_METADATA_LEN
        && raw.bytes().any(|b| b.is_ascii_alphanumeric())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'@')))
    .then_some(raw)
}

/// Reads the latest observed metadata for a known local session, newest first.
/// Missing snapshots return an empty list.
pub fn read_activity(
    paths: &RuntimePaths,
    session_id: &str,
) -> Result<Vec<NativeActivity>, CoreError> {
    validate_activity_session_id(session_id)?;
    let directory = activity_directory(paths);
    if !check_directory(&directory)? {
        return Ok(Vec::new());
    }
    read_snapshot(&directory.join(format!("{session_id}.json")))
}

/// Records one hook observation for an already-resolved local Wells session ID.
/// Concurrent hook invocations serialize updates while app readers use the atomic snapshot.
pub fn record_activity(
    paths: &RuntimePaths,
    session_id: &str,
    record: NativeActivity,
) -> Result<(), CoreError> {
    validate_activity_session_id(session_id)?;
    let directory = activity_directory(paths);
    let path = directory.join(format!("{session_id}.json"));
    if !valid_record(&record) {
        return Err(invalid_snapshot(&path));
    }
    match DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    if !check_directory(&directory)? {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }

    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join("write.lock"))?;
    check_file(&lock.metadata()?)?;
    lock.lock()?;

    let mut records = read_snapshot(&path)?;
    reduce(&mut records, record);
    write_json_atomic(&path, &records)
}

fn activity_directory(paths: &RuntimePaths) -> PathBuf {
    let mut name = paths
        .socket_path
        .file_name()
        .unwrap_or_default()
        .to_os_string();
    name.push(".activity");
    paths.socket_path.with_file_name(name)
}

fn check_directory(path: &Path) -> Result<bool, CoreError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    if !meta.is_dir() || !is_private(&meta) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    Ok(true)
}

fn is_private(meta: &Metadata) -> bool {
    meta.uid() == current_uid() && meta.mode() & 0o077 == 0
}

fn check_file(meta: &Metadata) -> Result<(), CoreError> {
    if !meta.is_file() || !is_private(meta) || meta.nlink() > 1 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    Ok(())
}

fn read_snapshot(path: &Path) -> Result<Vec<NativeActivity>, CoreError> {
    let file: File = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    check_file(&file.metadata()?)?;
    let mut data = Vec::new();
    file.take(MAX_SNAPSHOT_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(invalid_snapshot(path));
    }
    let records: Vec<NativeActivity> =
        serde_json::from_slice(&data).map_err(|_| invalid_snapshot(path))?;
    if records.len() > MAX_RECORDS || records.iter().any(|record| !valid_record(record)) {
        return Err(invalid_snapshot(path));
    }
    Ok(records)
}

fn invalid_snapshot(path: &Path) -> CoreError {
    CoreError::InvalidStateFile {
        path: path.to_owned(),
        detail: "invalid native activity snapshot".to_owned(),
    }
}

fn valid_record(record: &NativeActivity) -> bool {
    activity_metadata(&record.id).is_some()
        && [
            record.provider_session_id.as_deref(),
            record.role.as_deref(),
            record.model.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(|value| activity_metadata(value).is_some())
}

fn reduce(records: &mut Vec<NativeActivity>, mut event: NativeActivity) {
    if let Some(index) = records.iter().position(|previous| {
        previous.kind == event.kind
            && previous.id == event.id
            && previous.provider_session_id == event.provider_session_id
    }) {
        let mut previous = records.remove(index);
        if event.updated_at_ms < previous.updated_at_ms
            || (event.updated_at_ms == previous.updated_at_ms
                && previous.state == ActivityState::Completed)
        {
            previous.started_at_ms = previous
                .started_at_ms
                .into_iter()
                .chain(event.started_at_ms)
                .min();
            previous.role = previous.role.or(event.role);
            previous.model = previous.model.or(event.model);
            records.insert(index, previous);
            return;
        }
        event.started_at_ms = previous.started_at_ms.or(event.started_at_ms);
        event.role = event.role.or(previous.role);
        event.model = event.model.or(previous.model);
    }
    let index = records.partition_point(|record| record.updated_at_ms > event.updated_at_ms);
    records.insert(index, event);
    records.truncate(MAX_RECORDS);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subagent(id: &str, state: ActivityState, time: u64) -> NativeActivity {
        NativeActivity {
            kind: ActivityKind::Subagent,
            id: id.to_owned(),
            provider_session_id: Some("provider-id".to_owned()),
            role: None,
            model: None,
            state,
            started_at_ms: (state == ActivityState::Running).then_some(time),
            updated_at_ms: time,
        }
    }

    #[test]
    fn folds_related_events_and_preserves_observed_metadata() {
        let mut records = Vec::new();
        let mut start = subagent("child", ActivityState::Running, 10);
        start.role = Some("plugin:reviewer".to_owned());
        start.model = Some("claude-sonnet".to_owned());
        reduce(&mut records, start);
        reduce(
            &mut records,
            subagent("child", ActivityState::Completed, 30),
        );
        reduce(&mut records, subagent("child", ActivityState::Running, 20));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, ActivityState::Completed);
        assert_eq!(records[0].started_at_ms, Some(10));
        assert_eq!(records[0].updated_at_ms, 30);
        assert_eq!(records[0].model.as_deref(), Some("claude-sonnet"));
        assert_eq!(records[0].role.as_deref(), Some("plugin:reviewer"));

        reduce(
            &mut records,
            subagent("other", ActivityState::Completed, 40),
        );
        reduce(&mut records, subagent("other", ActivityState::Running, 40));
        assert_eq!(records[0].state, ActivityState::Completed);
        reduce(&mut records, subagent("other", ActivityState::Running, 35));
        assert_eq!(records[0].state, ActivityState::Completed);
        assert_eq!(records[0].started_at_ms, Some(35));
    }

    #[test]
    fn separates_identities_and_limits_the_snapshot_to_recent_activity() {
        let mut records = Vec::new();
        let mut other = subagent("child", ActivityState::Completed, 100);
        other.provider_session_id = Some("other-provider-id".to_owned());
        reduce(&mut records, other);
        reduce(&mut records, subagent("child", ActivityState::Running, 90));
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].started_at_ms, None);
        for i in 0..MAX_RECORDS {
            reduce(
                &mut records,
                subagent(&i.to_string(), ActivityState::Running, 200 + i as u64),
            );
        }
        assert_eq!(records.len(), MAX_RECORDS);
        assert_eq!(records[0].id, (MAX_RECORDS - 1).to_string());
        assert_eq!(records[MAX_RECORDS - 1].id, "0");
    }

    #[test]
    fn accepts_only_bounded_identifier_tokens() {
        for invalid in ["", "..", "a/b", "\\path", "a b", "role\ntext", "文"] {
            assert!(activity_metadata(invalid).is_none(), "{invalid:?}");
            assert!(
                validate_activity_session_id(invalid).is_err(),
                "{invalid:?}"
            );
        }
        assert!(activity_metadata("plugin:agent@1.2").is_some());
        assert!(validate_activity_session_id("442a43-a_4").is_ok());
        let long = "a".repeat(MAX_METADATA_LEN + 1);
        assert!(validate_activity_session_id(&long).is_err());
        assert!(activity_metadata(&long).is_none());
    }
}

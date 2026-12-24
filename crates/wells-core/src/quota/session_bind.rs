use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::adapters::is_valid_session_hash;
use crate::error::CoreError;
use crate::statefile::{read_json, write_json_atomic};

pub const CLAUDE_SESSION_MARKERS_DIR: &str = "claude-sessions";
const WELLS_ID_MAX_LEN: usize = 128;

#[must_use]
pub fn statusline_session_id(stdin: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(stdin).ok()?;
    let id = value.get("session_id")?.as_str()?.trim();
    is_valid_session_hash(id).then(|| id.to_owned())
}

fn is_plain_wells_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= WELLS_ID_MAX_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[must_use]
pub fn session_marker_path(capture: &Path, wells_session_id: &str) -> Option<PathBuf> {
    let id = wells_session_id.trim();
    if !is_plain_wells_id(id) {
        return None;
    }
    let dir = capture.parent()?.join(CLAUDE_SESSION_MARKERS_DIR);
    Some(dir.join(format!("{id}.json")))
}

#[must_use]
pub fn marker_holds(marker: &Path, claude_session_id: &str) -> bool {
    read_json::<String>(marker)
        .ok()
        .flatten()
        .is_some_and(|saved| saved == claude_session_id)
}

pub fn save_marker(marker: &Path, claude_session_id: &str) -> Result<(), CoreError> {
    write_json_atomic(marker, &claude_session_id)
}

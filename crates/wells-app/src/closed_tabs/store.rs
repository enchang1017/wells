use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{ClosedTab, ClosedTabStack};
use crate::panels::write_atomic;

pub const CLOSED_TABS_FILE_NAME: &str = "closed_tabs.json";
pub const CLOSED_TABS_MAX_FILE_BYTES: u64 = 1024 * 1024;
const CLOSED_TABS_FILE_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct ClosedTabsFile {
    version: u32,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    entries: Vec<ClosedTab>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClosedTabsLoad {
    pub stack: ClosedTabStack,
    pub warning: Option<String>,
}

#[must_use]
pub fn closed_tabs_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CLOSED_TABS_FILE_NAME)
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".corrupt");
    path.with_file_name(name)
}

fn parse(raw: &[u8]) -> Result<ClosedTabStack, String> {
    let file: ClosedTabsFile =
        serde_json::from_slice(raw).map_err(|err| format!("invalid closed tabs JSON: {err}"))?;
    if file.version == 0 || file.version > CLOSED_TABS_FILE_VERSION {
        return Err(format!(
            "unsupported closed tabs version {} (expected {CLOSED_TABS_FILE_VERSION})",
            file.version
        ));
    }
    Ok(ClosedTabStack::from_entries(file.entries, file.next_id))
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    if meta.len() > CLOSED_TABS_MAX_FILE_BYTES {
        return Err(format!(
            "{} is larger than {CLOSED_TABS_MAX_FILE_BYTES} bytes",
            path.display()
        ));
    }
    fs::read(path)
        .map(Some)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))
}

#[must_use]
pub fn load_closed_tabs(path: &Path) -> ClosedTabsLoad {
    let parsed = read_bounded(path).and_then(|raw| raw.map(|raw| parse(&raw)).transpose());
    match parsed {
        Ok(stack) => ClosedTabsLoad {
            stack: stack.unwrap_or_default(),
            warning: None,
        },
        Err(err) => {
            let backup = backup_path(path);
            let note = if fs::rename(path, &backup).is_ok() {
                format!("; moved to {}", backup.display())
            } else {
                String::new()
            };
            ClosedTabsLoad {
                stack: ClosedTabStack::default(),
                warning: Some(format!("Closed tab list reset: {err}{note}")),
            }
        }
    }
}

pub fn save_closed_tabs(path: &Path, stack: &ClosedTabStack) -> Result<(), String> {
    let file = ClosedTabsFile {
        version: CLOSED_TABS_FILE_VERSION,
        next_id: stack.next_id(),
        entries: stack.entries().to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|err| format!("cannot encode closed tabs: {err}"))?;
    write_atomic(path, &bytes)
}

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::statefile::{read_json, write_json_atomic};

const JOURNAL_FILE: &str = "journal.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalEntry {
    File {
        path: PathBuf,
        existed: bool,
        before: Option<String>,
        after: String,
        keys: Vec<String>,
        #[serde(default)]
        restored: bool,
    },
    Spaces {
        ids: Vec<String>,
        keys: Vec<String>,
        #[serde(default)]
        restored: bool,
    },
}

impl JournalEntry {
    #[must_use]
    pub fn is_restored(&self) -> bool {
        match self {
            Self::File { restored, .. } | Self::Spaces { restored, .. } => *restored,
        }
    }

    pub(super) fn mark_restored(&mut self) {
        match self {
            Self::File { restored, .. } | Self::Spaces { restored, .. } => *restored = true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub id: String,
    pub created_at_ms: u64,
    pub entries: Vec<JournalEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_at_ms: Option<u64>,
}

#[must_use]
pub fn migrate_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("migrate").join("herdr")
}

pub fn latest_active_journal(state_dir: &Path) -> Result<Option<(PathBuf, Journal)>, String> {
    let root = migrate_dir(state_dir);
    let mut dirs: Vec<PathBuf> = match fs::read_dir(&root) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.join(JOURNAL_FILE).is_file())
            .collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {}: {err}", root.display())),
    };
    dirs.sort();
    for dir in dirs.into_iter().rev() {
        let journal: Journal = read_json(&dir.join(JOURNAL_FILE))
            .map_err(|err| err.to_string())?
            .ok_or_else(|| format!("{} disappeared", dir.display()))?;
        if journal.rolled_back_at_ms.is_none() {
            return Ok(Some((dir, journal)));
        }
    }
    Ok(None)
}

pub(super) struct JournalWriter {
    pub dir: PathBuf,
    pub journal: Journal,
    files: usize,
}

impl JournalWriter {
    pub(super) fn create(state_dir: &Path, now_ms: u64) -> Result<Self, String> {
        let root = migrate_dir(state_dir);
        let mut suffix = 0u32;
        let (dir, id) = loop {
            let id = if suffix == 0 {
                format!("{now_ms:015}")
            } else {
                format!("{now_ms:015}-{suffix}")
            };
            let dir = root.join(&id);
            if !dir.exists() {
                break (dir, id);
            }
            suffix += 1;
        };
        fs::create_dir_all(dir.join("files"))
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        Ok(Self {
            dir,
            journal: Journal {
                id,
                created_at_ms: now_ms,
                entries: Vec::new(),
                rolled_back_at_ms: None,
            },
            files: 0,
        })
    }

    pub(super) fn keep_bytes(&mut self, label: &str, bytes: &[u8]) -> Result<String, String> {
        self.files += 1;
        let name = format!("files/{:03}.{label}", self.files);
        write_bytes_atomic(&self.dir.join(&name), bytes)?;
        Ok(name)
    }

    pub(super) fn push(&mut self, entry: JournalEntry) -> Result<(), String> {
        self.journal.entries.push(entry);
        self.save()
    }

    pub(super) fn save(&self) -> Result<(), String> {
        save_journal(&self.dir, &self.journal)
    }
}

pub(super) fn save_journal(dir: &Path, journal: &Journal) -> Result<(), String> {
    write_json_atomic(&dir.join(JOURNAL_FILE), journal).map_err(|err| err.to_string())
}

pub(super) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = parent.join(format!(".{file_name}.wells-migrate.tmp"));
    let result = fs::File::create(&temp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&temp, path));
    if let Err(err) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write {}: {err}", path.display()));
    }
    Ok(())
}

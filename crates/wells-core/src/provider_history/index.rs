//! `provider_history.json`: which sources are enabled and the lightweight index of what they hold.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::scan::SourceScan;
use super::{ImportedSession, Provider};
use crate::statefile::write_json_atomic;

pub const PROVIDER_HISTORY_FILE: &str = "provider_history.json";
pub const PROVIDER_HISTORY_VERSION: u32 = 1;
const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceState {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_scan_ms: Option<u64>,
    pub files_seen: usize,
    pub truncated: bool,
    pub root_missing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHistoryIndex {
    pub version: u32,
    #[serde(default)]
    pub prompt_dismissed: bool,
    #[serde(default)]
    pub sources: BTreeMap<Provider, SourceState>,
    #[serde(default)]
    pub entries: Vec<ImportedSession>,
}

impl Default for ProviderHistoryIndex {
    fn default() -> Self {
        Self {
            version: PROVIDER_HISTORY_VERSION,
            prompt_dismissed: false,
            sources: BTreeMap::new(),
            entries: Vec::new(),
        }
    }
}

impl ProviderHistoryIndex {
    #[must_use]
    pub fn enabled(&self, provider: Provider) -> bool {
        self.sources.get(&provider).is_some_and(|s| s.enabled)
    }

    #[must_use]
    pub fn any_enabled(&self) -> bool {
        Provider::ALL.into_iter().any(|p| self.enabled(p))
    }

    #[must_use]
    pub fn source(&self, provider: Provider) -> SourceState {
        self.sources.get(&provider).cloned().unwrap_or_default()
    }

    pub fn note_scan(&mut self, provider: Provider, scan: &SourceScan, now_ms: u64) {
        let state = self.sources.entry(provider).or_default();
        state.last_scan_ms = Some(now_ms);
        state.files_seen = scan.files_seen;
        state.truncated = scan.truncated;
        state.root_missing = scan.root_missing;
        state.root = Some(scan.root.clone());
    }

    pub fn sort_entries(&mut self) {
        self.entries.sort_by(|a, b| {
            (b.last_activity_ms, &a.provider, &a.session_id).cmp(&(
                a.last_activity_ms,
                &b.provider,
                &b.session_id,
            ))
        });
    }

    #[must_use]
    pub fn find(&self, provider: Provider, session_id: &str) -> Option<&ImportedSession> {
        self.entries
            .iter()
            .find(|e| e.provider == provider && e.session_id == session_id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexLoad {
    pub index: ProviderHistoryIndex,
    pub warning: Option<String>,
}

#[must_use]
pub fn index_path(state_dir: &Path) -> PathBuf {
    state_dir.join(PROVIDER_HISTORY_FILE)
}

fn quarantine(path: &Path, reason: &str) -> IndexLoad {
    let corrupt = path.with_extension("json.corrupt");
    let moved = std::fs::rename(path, &corrupt).is_ok();
    let warning = if moved {
        format!(
            "Imported history index was unreadable ({reason}); moved it to {} and started fresh.",
            corrupt.display()
        )
    } else {
        format!("Imported history index is unreadable ({reason}).")
    };
    IndexLoad {
        index: ProviderHistoryIndex::default(),
        warning: Some(warning),
    }
}

#[must_use]
pub fn load_index(state_dir: &Path) -> IndexLoad {
    let path = index_path(state_dir);
    let fresh = |warning| IndexLoad {
        index: ProviderHistoryIndex::default(),
        warning,
    };
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return fresh(None),
        Err(err) => return fresh(Some(format!("cannot read {}: {err}", path.display()))),
    };
    if meta.len() > MAX_INDEX_BYTES {
        return quarantine(&path, "too large");
    }
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(err) => return fresh(Some(format!("cannot read {}: {err}", path.display()))),
    };
    match serde_json::from_slice::<ProviderHistoryIndex>(&raw) {
        Ok(index) if index.version == PROVIDER_HISTORY_VERSION => IndexLoad {
            index,
            warning: None,
        },
        Ok(index) => quarantine(&path, &format!("unsupported version {}", index.version)),
        Err(err) => quarantine(&path, &err.to_string()),
    }
}

pub fn save_index(state_dir: &Path, index: &ProviderHistoryIndex) -> Result<(), String> {
    let path = index_path(state_dir);
    write_json_atomic(&path, index).map_err(|err| format!("cannot save {}: {err}", path.display()))
}

pub fn set_source_enabled(
    state_dir: &Path,
    provider: Provider,
    enabled: bool,
) -> Result<ProviderHistoryIndex, String> {
    let mut index = load_index(state_dir).index;
    let state = index.sources.entry(provider).or_default();
    state.enabled = enabled;
    if !enabled {
        *state = SourceState::default();
        index.entries.retain(|e| e.provider != provider);
    }
    index.prompt_dismissed = true;
    save_index(state_dir, &index)?;
    Ok(index)
}

pub fn forget_index(state_dir: &Path) -> Result<bool, String> {
    let path = index_path(state_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot remove {}: {err}", path.display())),
    }
}

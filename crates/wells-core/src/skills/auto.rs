use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::plan::PlanItem;

pub const AUTO_SYNC_DEBOUNCE_MS: u64 = 2_000;

pub fn personal_fingerprints(dir: &Path) -> BTreeMap<String, String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return BTreeMap::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| {
            let mut parts = Vec::new();
            fingerprint(&e.path(), "", 0, &mut parts);
            (
                e.file_name().to_string_lossy().into_owned(),
                parts.join("|"),
            )
        })
        .collect()
}

fn fingerprint(path: &Path, rel: &str, depth: usize, out: &mut Vec<String>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    out.push(format!(
        "{rel}:{}:{}:{}:{}",
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.mode()
    ));
    if !meta.is_dir() || depth > 8 || out.len() > 4096 {
        return;
    }
    let Ok(children) = fs::read_dir(path) else {
        return;
    };
    let mut names: Vec<_> = children.filter_map(Result::ok).collect();
    names.sort_by_key(fs::DirEntry::file_name);
    for child in names {
        let child_rel = format!("{rel}/{}", child.file_name().to_string_lossy());
        fingerprint(&child.path(), &child_rel, depth + 1, out);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoSyncDebouncer {
    baseline: Option<BTreeMap<String, String>>,
    pending: BTreeSet<String>,
    last_change_ms: u64,
}

impl AutoSyncDebouncer {
    pub fn observe(&mut self, current: BTreeMap<String, String>, now_ms: u64) {
        let Some(previous) = self.baseline.replace(current.clone()) else {
            return;
        };
        let names: BTreeSet<&String> = previous.keys().chain(current.keys()).collect();
        let changed: Vec<String> = names
            .into_iter()
            .filter(|name| previous.get(*name) != current.get(*name))
            .cloned()
            .collect();
        if !changed.is_empty() {
            self.pending.extend(changed);
            self.last_change_ms = now_ms;
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn take_due(&mut self, now_ms: u64, debounce_ms: u64) -> BTreeSet<String> {
        if self.pending.is_empty() || now_ms.saturating_sub(self.last_change_ms) < debounce_ms {
            return BTreeSet::new();
        }
        std::mem::take(&mut self.pending)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotifyDedupe {
    seen: BTreeSet<String>,
}

impl NotifyDedupe {
    pub fn should_notify(&mut self, item: &PlanItem, source_tree: &str) -> bool {
        let key = format!(
            "{}|{}|{}|{source_tree}",
            item.name,
            item.dir.display(),
            item.action.as_str()
        );
        self.seen.insert(key)
    }
}

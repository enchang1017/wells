use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use super::journal::{JournalEntry, latest_active_journal, save_journal, write_bytes_atomic};
use super::layout_port::{LayoutPort, LayoutWrite};
use super::spaces::space_has_sessions;

const LAYOUT_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptItem {
    pub target: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RollbackReport {
    pub journal: PathBuf,
    pub restored: Vec<String>,
    pub kept: Vec<KeptItem>,
    pub complete: bool,
}

pub fn rollback_last(
    state_dir: &Path,
    force: bool,
    mut port: Option<&mut dyn LayoutPort>,
    now_ms: u64,
) -> Result<RollbackReport, String> {
    let (dir, mut journal) = latest_active_journal(state_dir)?
        .ok_or_else(|| "nothing to roll back: no Herdr import is recorded".to_owned())?;
    if port.is_none() && has_pending_spaces(&journal.entries) {
        return Err(
            "removing imported Spaces needs the Wells daemon; start it with `wells server start` and run rollback again"
                .to_owned(),
        );
    }
    let mut report = RollbackReport {
        journal: dir.clone(),
        restored: Vec::new(),
        kept: Vec::new(),
        complete: false,
    };
    for index in (0..journal.entries.len()).rev() {
        if journal.entries[index].is_restored() {
            continue;
        }
        let entry = &mut journal.entries[index];
        if undo_entry(&dir, entry, force, port.as_deref_mut(), &mut report)? {
            entry.mark_restored();
        }
        save_journal(&dir, &journal)?;
    }
    report.complete = journal.entries.iter().all(JournalEntry::is_restored);
    if report.complete {
        journal.rolled_back_at_ms = Some(now_ms);
        save_journal(&dir, &journal)?;
    }
    Ok(report)
}

fn has_pending_spaces(entries: &[JournalEntry]) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry,
            JournalEntry::Spaces {
                restored: false,
                ..
            }
        )
    })
}

fn undo_entry<'p>(
    dir: &Path,
    entry: &mut JournalEntry,
    force: bool,
    port: Option<&mut (dyn LayoutPort + 'p)>,
    report: &mut RollbackReport,
) -> Result<bool, String> {
    match entry {
        JournalEntry::File {
            path,
            existed,
            before,
            after,
            ..
        } => {
            let saved = Saved {
                existed: *existed,
                before: before.as_deref(),
                after,
            };
            restore_file(dir, path, &saved, force, report)
        }
        JournalEntry::Spaces { ids, .. } => match port {
            Some(port) => remove_spaces(port, ids, report),
            None => Ok(false),
        },
    }
}

struct Saved<'a> {
    existed: bool,
    before: Option<&'a str>,
    after: &'a str,
}

fn restore_file(
    dir: &Path,
    path: &Path,
    saved: &Saved<'_>,
    force: bool,
    report: &mut RollbackReport,
) -> Result<bool, String> {
    let shown = path.display().to_string();
    let current = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("cannot read {shown}: {err}")),
    };
    let after_bytes = std::fs::read(dir.join(saved.after))
        .map_err(|err| format!("the journal copy of {shown} is missing: {err}"))?;
    let untouched = current.as_deref() == Some(after_bytes.as_slice());
    if !untouched && !force && !(current.is_none() && !saved.existed) {
        report.kept.push(KeptItem {
            target: shown,
            reason: "changed after the import; kept (use --force to restore the pre-import copy)"
                .to_owned(),
        });
        return Ok(false);
    }
    match saved.before {
        Some(name) => {
            let bytes = std::fs::read(dir.join(name))
                .map_err(|err| format!("the backup of {shown} is missing: {err}"))?;
            write_bytes_atomic(path, &bytes)?;
        }
        None => match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("cannot remove {shown}: {err}")),
        },
    }
    report.restored.push(shown);
    Ok(true)
}

fn remove_spaces(
    port: &mut dyn LayoutPort,
    ids: &mut Vec<String>,
    report: &mut RollbackReport,
) -> Result<bool, String> {
    for _ in 0..LAYOUT_ATTEMPTS {
        let (revision, document) = port.get()?;
        let Some(Value::Object(mut document)) = document else {
            ids.clear();
            return Ok(true);
        };
        let Some(Value::Array(spaces)) = document.get_mut("spaces") else {
            ids.clear();
            return Ok(true);
        };
        let mut removed = Vec::new();
        let mut busy = Vec::new();
        spaces.retain(|space| {
            let id = space.get("id").and_then(Value::as_str).unwrap_or_default();
            if !ids.iter().any(|wanted| wanted == id) {
                return true;
            }
            if space_has_sessions(space) {
                busy.push(id.to_owned());
                return true;
            }
            removed.push(space_label(space, id));
            false
        });
        if !removed.is_empty() {
            match port.update(revision, Value::Object(document))? {
                LayoutWrite::Stored(_) => {}
                LayoutWrite::Conflict => continue,
            }
        }
        report.restored.extend(removed);
        report.kept.extend(busy.iter().map(|id| KeptItem {
            target: format!("Space {id}"),
            reason: "has running sessions mounted; close them and run rollback again".to_owned(),
        }));
        let done = busy.is_empty();
        *ids = busy;
        return Ok(done);
    }
    Err("the shared layout kept changing; run rollback again".to_owned())
}

fn space_label(space: &Value, id: &str) -> String {
    let name = space
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let folder = space
        .get("default_cwd")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name.is_empty() {
        format!("Space {id} ({folder})")
    } else {
        format!("Space {name} ({folder})")
    }
}

//! Bounded, read-only walk of an enabled provider's transcript directory.

use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::index::{ProviderHistoryIndex, load_index, save_index};
use super::parse::{Transcript, parse_transcript};
use super::redact::redact_secrets;
use super::{HistoryRoots, ImportedSession, ParseStatus, Provider};

pub const HEAD_BYTES: u64 = 256 * 1024;
pub const MAX_FILES_PER_SOURCE: usize = 5000;
const LEGACY_JSON_BYTES: u64 = 4 * 1024 * 1024;
const TITLE_CHARS: usize = 120;
const SCAN_MESSAGES: usize = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceScan {
    pub provider: Provider,
    pub root: PathBuf,
    pub root_missing: bool,
    pub files_seen: usize,
    pub files_read: usize,
    pub truncated: bool,
    pub entries: Vec<ImportedSession>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RescanReport {
    pub index: ProviderHistoryIndex,
    pub scans: Vec<SourceScan>,
    pub warning: Option<String>,
}

const fn max_depth(provider: Provider) -> usize {
    match provider {
        Provider::Claude => 2,
        Provider::Codex => 4,
    }
}

fn wanted(provider: Provider, name: &str) -> bool {
    match provider {
        Provider::Claude => name.ends_with(".jsonl"),
        Provider::Codex => {
            name.starts_with("rollout-") && (name.ends_with(".jsonl") || name.ends_with(".json"))
        }
    }
}

fn walk(provider: Provider, dir: &Path, depth: usize, out: &mut Vec<(PathBuf, Metadata)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && depth + 1 < max_depth(provider) {
            walk(provider, &path, depth + 1, out);
        } else if meta.is_file()
            && (provider == Provider::Codex || depth == 1)
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| wanted(provider, n))
        {
            out.push((path, meta));
        }
    }
}

fn mtime_ms(meta: &Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn read_head(path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, size <= limit))
}

pub(crate) fn head_limit(path: &Path) -> u64 {
    if path.extension().is_some_and(|ext| ext == "json") {
        LEGACY_JSON_BYTES
    } else {
        HEAD_BYTES
    }
}

fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = redact_secrets(&flat);
    if redacted.chars().count() <= TITLE_CHARS {
        return redacted;
    }
    let mut cut: String = redacted.chars().take(TITLE_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn id_from_name(provider: Provider, path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if provider == Provider::Codex && stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && tail.contains('-') {
            return tail.to_owned();
        }
    }
    stem.to_owned()
}

fn status_of(t: &Transcript) -> ParseStatus {
    if t.recognized == 0 {
        ParseStatus::Unrecognized
    } else if t.skipped > 0 {
        ParseStatus::Partial {
            skipped_lines: t.skipped,
        }
    } else {
        ParseStatus::Ok
    }
}

fn index_entry(provider: Provider, path: PathBuf, meta: &Metadata) -> ImportedSession {
    let mtime = mtime_ms(meta);
    let mut entry = ImportedSession {
        provider,
        session_id: id_from_name(provider, &path),
        title: None,
        cwd: None,
        model: None,
        started_at_ms: None,
        last_activity_ms: mtime,
        size: meta.len(),
        mtime_ms: mtime,
        format: "unknown".to_owned(),
        status: ParseStatus::Unrecognized,
        path,
    };
    let (bytes, complete) = match read_head(&entry.path, head_limit(&entry.path)) {
        Ok(read) => read,
        Err(err) => {
            entry.status = ParseStatus::Unreadable {
                error: err.to_string(),
            };
            return entry;
        }
    };
    let t = parse_transcript(provider, &bytes, complete, SCAN_MESSAGES);
    entry.status = status_of(&t);
    entry.title = t
        .summary
        .as_deref()
        .or(t.first_prompt.as_deref())
        .map(one_line);
    entry.cwd = t.cwd.clone();
    entry.model = t.model.clone();
    entry.started_at_ms = t.started_at_ms;
    entry.last_activity_ms = t.last_at_ms.unwrap_or(0).max(mtime);
    entry.format.clone_from(&t.format);
    if let Some(id) = t.session_id.filter(|id| is_plain_id(id)) {
        entry.session_id = id;
    }
    entry
}

fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[must_use]
pub fn scan_source(provider: Provider, root: &Path, previous: &[ImportedSession]) -> SourceScan {
    let mut scan = SourceScan {
        provider,
        root: root.to_path_buf(),
        root_missing: !root.is_dir(),
        files_seen: 0,
        files_read: 0,
        truncated: false,
        entries: Vec::new(),
    };
    if scan.root_missing {
        return scan;
    }
    let mut files = Vec::new();
    walk(provider, root, 0, &mut files);
    scan.files_seen = files.len();
    files.sort_by_key(|(path, meta)| (std::cmp::Reverse(mtime_ms(meta)), path.clone()));
    scan.truncated = files.len() > MAX_FILES_PER_SOURCE;
    files.truncate(MAX_FILES_PER_SOURCE);
    let known: HashMap<&Path, &ImportedSession> = previous
        .iter()
        .filter(|e| e.provider == provider)
        .map(|e| (e.path.as_path(), e))
        .collect();
    for (path, meta) in files {
        match known.get(path.as_path()) {
            Some(old) if old.size == meta.len() && old.mtime_ms == mtime_ms(&meta) => {
                scan.entries.push((*old).clone());
            }
            _ => {
                scan.files_read += 1;
                scan.entries.push(index_entry(provider, path, &meta));
            }
        }
    }
    scan
}

#[must_use]
pub fn scan_dir_files(provider: Provider, dir: &Path, min_mtime_ms: u64) -> Vec<ImportedSession> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, Metadata)> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|n| wanted(provider, n))
        })
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            (meta.is_file() && mtime_ms(&meta) >= min_mtime_ms).then(|| (entry.path(), meta))
        })
        .collect();
    files.sort_by_key(|(path, meta)| (std::cmp::Reverse(mtime_ms(meta)), path.clone()));
    files.truncate(MAX_FILES_PER_SOURCE);
    files
        .into_iter()
        .map(|(path, meta)| index_entry(provider, path, &meta))
        .collect()
}

pub fn rescan_enabled(
    state_dir: &Path,
    roots: &HistoryRoots,
    now_ms: u64,
) -> Result<RescanReport, String> {
    let loaded = load_index(state_dir);
    let mut index: ProviderHistoryIndex = loaded.index;
    let mut scans = Vec::new();
    for provider in Provider::ALL {
        if !index.enabled(provider) {
            index.entries.retain(|e| e.provider != provider);
            continue;
        }
        let scan = scan_source(provider, roots.root(provider), &index.entries);
        index.entries.retain(|e| e.provider != provider);
        index.entries.extend(scan.entries.iter().cloned());
        index.note_scan(provider, &scan, now_ms);
        scans.push(scan);
    }
    index.sort_entries();
    save_index(state_dir, &index)?;
    Ok(RescanReport {
        index,
        scans,
        warning: loaded.warning,
    })
}

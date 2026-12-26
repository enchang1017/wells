//! Codex rollout files (`$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<time>-<id>.jsonl`): the ID
//! encoded in a rollout path, the rollout a running Codex holds open, and the day folders that
//! can hold a session's rollouts (ADR-0060).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::adapters::is_valid_session_hash;
use crate::provider_history::civil_from_days;

pub const ENV_CODEX_HOME: &str = "CODEX_HOME";
pub const MAX_DAY_DIRS: i64 = 62;
const DAY_MS: u64 = 86_400_000;
const ID_LEN: usize = 36;
const HEAD_LINE_BYTES: u64 = 1024 * 1024;

pub fn codex_sessions_root(lookup: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
    get(ENV_CODEX_HOME)
        .map(PathBuf::from)
        .or_else(|| get("HOME").map(|home| Path::new(&home).join(".codex")))
        .map(|dir| dir.join("sessions"))
}

fn is_uuid_like(text: &str) -> bool {
    text.len() == ID_LEN
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[must_use]
pub fn rollout_id_from_path(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let at = stem.len().checked_sub(ID_LEN)?;
    let id = stem.get(at..)?;
    let joined = at == 0 || stem[..at].ends_with('-');
    (joined && is_uuid_like(id) && is_valid_session_hash(id)).then(|| id.to_owned())
}

fn first_line(path: &Path) -> Option<Value> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file.take(HEAD_LINE_BYTES))
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str(&line).ok()
}

#[must_use]
pub fn is_subagent_meta(line: &Value) -> bool {
    let meta = line.get("payload").unwrap_or(line);
    meta.get("source")
        .and_then(Value::as_object)
        .is_some_and(|source| source.contains_key("subagent"))
}

#[must_use]
pub fn pick_open_rollout(
    candidates: Vec<(PathBuf, String)>,
    is_subagent: impl Fn(&Path) -> bool,
) -> Option<String> {
    let mut candidates = candidates;
    candidates.sort_by(|a, b| b.0.file_name().cmp(&a.0.file_name()));
    candidates.dedup_by(|a, b| a.1 == b.1);
    if candidates.len() <= 1 {
        return candidates.pop().map(|(_, id)| id);
    }
    candidates
        .into_iter()
        .find(|(path, _)| !is_subagent(path))
        .map(|(_, id)| id)
}

#[must_use]
pub fn live_rollout_id(open_paths: &[PathBuf]) -> Option<String> {
    let candidates = open_paths
        .iter()
        .filter_map(|path| rollout_id_from_path(path).map(|id| (path.clone(), id)))
        .collect();
    pick_open_rollout(candidates, |path| {
        first_line(path).is_some_and(|line| is_subagent_meta(&line))
    })
}

fn day_of(ms: u64) -> i64 {
    i64::try_from(ms / DAY_MS).unwrap_or(i64::MAX)
}

#[must_use]
pub fn day_dirs(root: &Path, start_ms: u64, end_ms: u64) -> Vec<PathBuf> {
    let last = day_of(end_ms.max(start_ms)).saturating_add(1);
    let first = day_of(start_ms)
        .saturating_sub(1)
        .max(last.saturating_sub(MAX_DAY_DIRS - 1));
    (first..=last)
        .map(|day| {
            let (year, month, date) = civil_from_days(day);
            root.join(format!("{year:04}"))
                .join(format!("{month:02}"))
                .join(format!("{date:02}"))
        })
        .collect()
}

#[cfg(test)]
#[path = "codex_rollout_tests.rs"]
mod tests;

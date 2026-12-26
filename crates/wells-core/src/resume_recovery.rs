//! Recovers a missing Claude or Codex conversation ID for a revived session from the agent's own
//! transcript or rollout files, only when the match is unambiguous (ADR-0058, ADR-0060).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use wells_protocol::{AgentKind, ProcessState};

use crate::adapters::{AgentRegistry, is_valid_session_hash};
use crate::codex_rollout::{codex_sessions_root, day_dirs};
use crate::persist::{AuditKind, SessionRecord};
use crate::provider_history::{ImportedSession, Provider, scan_dir_files};
use crate::team_revive::{ReviveInputs, TeamRevivePlan, plan_team_revive};

pub const LIFETIME_SLACK_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptSpan {
    pub session_id: String,
    pub cwd: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TranscriptSpan {
    fn from_imported(entry: &ImportedSession) -> Self {
        let end_ms = entry.last_activity_ms;
        Self {
            session_id: entry.session_id.clone(),
            cwd: entry.cwd.clone(),
            start_ms: entry.started_at_ms.unwrap_or(end_ms).min(end_ms),
            end_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetime {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Lifetime {
    #[must_use]
    pub fn overlaps(&self, start_ms: u64, end_ms: u64) -> bool {
        start_ms <= self.end_ms.saturating_add(LIFETIME_SLACK_MS)
            && end_ms.saturating_add(LIFETIME_SLACK_MS) >= self.start_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    Found(String),
    Ambiguous,
    NotFound,
}

#[must_use]
pub fn record_kind(record: &SessionRecord) -> AgentKind {
    record
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| crate::adapters::detect_from_command(&record.command))
}

#[must_use]
pub fn has_session_hash(record: &SessionRecord) -> bool {
    record
        .meta
        .agent_session_hash
        .as_deref()
        .is_some_and(|hash| !hash.trim().is_empty())
}

#[must_use]
pub fn session_lifetime(record: &SessionRecord) -> Lifetime {
    let start_ms = record.created_at_ms;
    let exited = match record.process {
        ProcessState::Exited { exited_at_ms, .. } => Some(exited_at_ms),
        _ => None,
    };
    let lost = record
        .events
        .iter()
        .filter(|entry| matches!(entry.kind, AuditKind::Lost { .. }))
        .map(|entry| entry.timestamp_ms)
        .min();
    let last_event = record.events.iter().map(|entry| entry.timestamp_ms).max();
    let end_ms = exited.or(lost).or(last_event).unwrap_or(start_ms);
    Lifetime {
        start_ms,
        end_ms: end_ms.max(start_ms),
    }
}

#[must_use]
pub fn encode_claude_project(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn claude_projects_root(lookup: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
    get("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| get("HOME").map(|home| Path::new(&home).join(".claude")))
        .map(|dir| dir.join("projects"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryRoots {
    pub claude_projects: Option<PathBuf>,
    pub codex_sessions: Option<PathBuf>,
}

impl RecoveryRoots {
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            claude_projects: claude_projects_root(&lookup),
            codex_sessions: codex_sessions_root(&lookup),
        }
    }

    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }
}

fn same_dir(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.trim().trim_end_matches('/').to_owned();
    norm(a) == norm(b)
}

fn claimed_hashes<'a>(record: &SessionRecord, records: &'a [SessionRecord]) -> HashSet<&'a str> {
    records
        .iter()
        .filter(|other| other.id != record.id)
        .filter_map(|other| other.meta.agent_session_hash.as_deref())
        .map(str::trim)
        .collect()
}

fn has_concurrent(spans: &[&TranscriptSpan]) -> bool {
    let mut sorted: Vec<&&TranscriptSpan> = spans.iter().collect();
    sorted.sort_by_key(|span| (span.start_ms, span.end_ms));
    let mut max_end: Option<u64> = None;
    for span in sorted {
        if max_end.is_some_and(|end| span.start_ms < end) {
            return true;
        }
        max_end = Some(max_end.map_or(span.end_ms, |end| end.max(span.end_ms)));
    }
    false
}

fn contended(record: &SessionRecord, records: &[SessionRecord], chosen: &TranscriptSpan) -> bool {
    let kind = record_kind(record);
    records.iter().any(|other| {
        other.id != record.id
            && !has_session_hash(other)
            && same_dir(&other.cwd, &record.cwd)
            && record_kind(other) == kind
            && session_lifetime(other).overlaps(chosen.start_ms, chosen.end_ms)
    })
}

#[must_use]
pub fn pick_transcript(
    record: &SessionRecord,
    records: &[SessionRecord],
    transcripts: &[TranscriptSpan],
) -> Recovery {
    let claimed = claimed_hashes(record, records);
    let life = session_lifetime(record);
    let candidates: Vec<&TranscriptSpan> = transcripts
        .iter()
        .filter(|span| is_valid_session_hash(&span.session_id))
        .filter(|span| !claimed.contains(span.session_id.as_str()))
        .filter(|span| {
            span.cwd
                .as_deref()
                .is_none_or(|cwd| same_dir(cwd, &record.cwd))
        })
        .filter(|span| life.overlaps(span.start_ms, span.end_ms))
        .collect();
    let Some(chosen) = candidates
        .iter()
        .max_by_key(|span| (span.start_ms, span.end_ms))
    else {
        return Recovery::NotFound;
    };
    if has_concurrent(&candidates) || contended(record, records, chosen) {
        return Recovery::Ambiguous;
    }
    Recovery::Found(chosen.session_id.clone())
}

fn cwd_spellings(cwd: &str) -> Vec<String> {
    let plain = cwd.trim().trim_end_matches('/').to_owned();
    let real = std::fs::canonicalize(&plain)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|real| *real != plain);
    std::iter::once(plain).chain(real).collect()
}

#[must_use]
pub fn claude_transcripts(projects_root: &Path, record: &SessionRecord) -> Vec<TranscriptSpan> {
    let min_mtime = session_lifetime(record)
        .start_ms
        .saturating_sub(LIFETIME_SLACK_MS);
    let spellings = cwd_spellings(&record.cwd);
    spellings
        .iter()
        .flat_map(|cwd| {
            scan_dir_files(
                Provider::Claude,
                &projects_root.join(encode_claude_project(cwd)),
                min_mtime,
            )
        })
        .map(|entry| {
            let span = TranscriptSpan::from_imported(&entry);
            let alias = span
                .cwd
                .as_deref()
                .is_some_and(|cwd| spellings.iter().any(|known| same_dir(known, cwd)));
            TranscriptSpan {
                cwd: alias.then(|| record.cwd.clone()).or(span.cwd.clone()),
                ..span
            }
        })
        .collect()
}

#[must_use]
pub fn codex_transcripts(sessions_root: &Path, record: &SessionRecord) -> Vec<TranscriptSpan> {
    let life = session_lifetime(record);
    let min_mtime = life.start_ms.saturating_sub(LIFETIME_SLACK_MS);
    let spellings = cwd_spellings(&record.cwd);
    let known_cwd = |cwd: &str| spellings.iter().any(|known| same_dir(known, cwd));
    day_dirs(sessions_root, life.start_ms, life.end_ms)
        .iter()
        .flat_map(|dir| scan_dir_files(Provider::Codex, dir, min_mtime))
        .map(|entry| TranscriptSpan::from_imported(&entry))
        .filter(|span| span.cwd.as_deref().is_some_and(known_cwd))
        .map(|span| TranscriptSpan {
            cwd: Some(record.cwd.clone()),
            ..span
        })
        .collect()
}

#[must_use]
pub fn needs_recovery(record: &SessionRecord) -> bool {
    matches!(record_kind(record), AgentKind::Claude | AgentKind::Codex) && !has_session_hash(record)
}

#[must_use]
pub fn recover_claude_hash(
    record: &SessionRecord,
    records: &[SessionRecord],
    projects_root: &Path,
) -> Recovery {
    pick_transcript(record, records, &claude_transcripts(projects_root, record))
}

#[must_use]
pub fn recover_hash(
    record: &SessionRecord,
    records: &[SessionRecord],
    roots: &RecoveryRoots,
) -> Recovery {
    if !needs_recovery(record) {
        return Recovery::NotFound;
    }
    let spans = match record_kind(record) {
        AgentKind::Claude => roots
            .claude_projects
            .as_deref()
            .map(|root| claude_transcripts(root, record)),
        AgentKind::Codex => roots
            .codex_sessions
            .as_deref()
            .map(|root| codex_transcripts(root, record)),
        _ => None,
    };
    spans.map_or(Recovery::NotFound, |spans| {
        pick_transcript(record, records, &spans)
    })
}

fn with_hash(record: &SessionRecord, hash: String) -> SessionRecord {
    let mut meta = record.meta.clone();
    meta.agent_session_hash = Some(hash);
    SessionRecord {
        meta,
        ..record.clone()
    }
}

#[must_use]
pub fn recover_record(
    record: &SessionRecord,
    records: &[SessionRecord],
    roots: &RecoveryRoots,
) -> SessionRecord {
    match recover_hash(record, records, roots) {
        Recovery::Found(hash) => with_hash(record, hash),
        Recovery::Ambiguous | Recovery::NotFound => record.clone(),
    }
}

#[must_use]
pub fn recover_missing_hashes(
    plan: TeamRevivePlan,
    records: &[SessionRecord],
    roots: &RecoveryRoots,
) -> TeamRevivePlan {
    let revive = plan
        .revive
        .into_iter()
        .map(|candidate| crate::team_revive::ReviveCandidate {
            record: recover_record(&candidate.record, records, roots),
            ..candidate
        })
        .collect();
    TeamRevivePlan { revive, ..plan }
}

#[must_use]
pub fn plan_team_revive_with_recovery(
    inputs: &ReviveInputs<'_>,
    dir_exists: impl Fn(&str) -> bool,
    roots: &RecoveryRoots,
) -> TeamRevivePlan {
    recover_missing_hashes(plan_team_revive(inputs, dir_exists), inputs.records, roots)
}

#[must_use]
pub fn starts_fresh(record: &SessionRecord, registry: &AgentRegistry) -> bool {
    !has_session_hash(record)
        && registry
            .get(&record_kind(record))
            .is_some_and(|adapter| !adapter.resume_args.is_empty())
}

#[cfg(test)]
#[path = "resume_recovery_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "resume_recovery_codex_tests.rs"]
mod codex_tests;

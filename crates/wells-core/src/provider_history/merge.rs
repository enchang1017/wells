//! One row per conversation: Wells records and imported transcripts joined on
//! (provider, original session id), filtered and sorted by last activity.

use std::collections::BTreeMap;

use serde::Serialize;
use wells_protocol::{AgentKind, ProcessState};

use super::{ImportedSession, Provider};
use crate::adapters::AgentRegistry;
use crate::persist::SessionRecord;
use crate::session_title::{explicit_title, fallback_title};

const WELLS_ONLY: &str = "wells";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct RowKey {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WellsSide {
    pub session_id: String,
    pub name: Option<String>,
    pub cwd: String,
    pub created_at_ms: u64,
    pub last_activity_ms: u64,
    pub team_name: Option<String>,
    pub records: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryRow {
    pub key: RowKey,
    pub agent_kind: AgentKind,
    pub provider: Option<Provider>,
    pub original_id: Option<String>,
    pub wells: Option<WellsSide>,
    pub imported: Option<ImportedSession>,
    pub title: String,
    #[serde(skip)]
    pub named: bool,
    pub cwd: Option<String>,
    pub last_activity_ms: u64,
}

impl HistoryRow {
    #[must_use]
    pub fn badges(&self) -> Vec<&'static str> {
        let mut badges = Vec::new();
        if self.wells.is_some() {
            badges.push("Wells");
        }
        if let Some(imported) = &self.imported {
            badges.push(imported.provider.label());
        }
        badges
    }

    #[must_use]
    pub fn handle(&self) -> String {
        match (&self.provider, &self.original_id) {
            (Some(provider), Some(id)) => format!("{}:{id}", provider.id()),
            _ => format!("{}:{}", self.key.kind, self.key.id),
        }
    }
}

fn record_activity(record: &SessionRecord) -> u64 {
    let exited = match &record.process {
        ProcessState::Exited { exited_at_ms, .. } => *exited_at_ms,
        _ => 0,
    };
    let last_event = record.events.last().map_or(0, |e| e.timestamp_ms);
    record
        .created_at_ms
        .max(exited)
        .max(last_event)
        .max(record.removed_at_ms.unwrap_or(0))
}

fn wells_side(record: &SessionRecord) -> WellsSide {
    WellsSide {
        session_id: record.id.as_str().to_owned(),
        name: record.name.clone(),
        cwd: record
            .meta
            .worktree_path
            .clone()
            .filter(|w| !w.trim().is_empty())
            .unwrap_or_else(|| record.cwd.clone()),
        created_at_ms: record.created_at_ms,
        last_activity_ms: record_activity(record),
        team_name: record.meta.team_name.clone(),
        records: 1,
    }
}

fn wells_row(record: &SessionRecord, registry: &AgentRegistry) -> HistoryRow {
    let kind = record
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&record.command));
    let hash = record
        .meta
        .agent_session_hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty() && kind != AgentKind::Shell)
        .map(str::to_owned);
    let side = wells_side(record);
    let key = match &hash {
        Some(hash) => RowKey {
            kind: kind.to_string(),
            id: hash.clone(),
        },
        None => RowKey {
            kind: WELLS_ONLY.to_owned(),
            id: side.session_id.clone(),
        },
    };
    let explicit = explicit_title(record);
    let named = explicit.is_some();
    let title = explicit.unwrap_or_else(|| fallback_title(record, registry));
    HistoryRow {
        key,
        provider: Provider::from_agent_kind(&kind),
        agent_kind: kind,
        original_id: hash,
        title,
        named,
        cwd: Some(side.cwd.clone()),
        last_activity_ms: side.last_activity_ms,
        wells: Some(side),
        imported: None,
    }
}

fn add_wells(rows: &mut BTreeMap<RowKey, HistoryRow>, row: HistoryRow) {
    let Some(existing) = rows.get_mut(&row.key) else {
        rows.insert(row.key.clone(), row);
        return;
    };
    let count = existing.wells.as_ref().map_or(0, |w| w.records) + 1;
    if row.last_activity_ms > existing.last_activity_ms {
        *existing = row;
    }
    if let Some(wells) = existing.wells.as_mut() {
        wells.records = count;
    }
}

fn add_imported(rows: &mut BTreeMap<RowKey, HistoryRow>, entry: &ImportedSession) {
    let key = RowKey {
        kind: entry.provider.agent_kind().to_string(),
        id: entry.session_id.clone(),
    };
    let row = rows.entry(key.clone()).or_insert_with(|| HistoryRow {
        key,
        agent_kind: entry.provider.agent_kind(),
        provider: Some(entry.provider),
        original_id: Some(entry.session_id.clone()),
        wells: None,
        imported: None,
        title: entry.session_id.chars().take(8).collect(),
        named: false,
        cwd: None,
        last_activity_ms: 0,
    });
    if let Some(title) = entry.title.clone().filter(|_| !row.named) {
        row.title = title;
    }
    if row.cwd.is_none() {
        row.cwd.clone_from(&entry.cwd);
    }
    row.last_activity_ms = row.last_activity_ms.max(entry.last_activity_ms);
    row.imported = Some(entry.clone());
}

#[must_use]
pub fn merge_rows(
    records: &[SessionRecord],
    imported: &[ImportedSession],
    registry: &AgentRegistry,
) -> Vec<HistoryRow> {
    let mut rows = BTreeMap::new();
    for record in records {
        add_wells(&mut rows, wells_row(record, registry));
    }
    for entry in imported {
        add_imported(&mut rows, entry);
    }
    let mut out: Vec<HistoryRow> = rows.into_values().collect();
    out.sort_by(|a, b| (b.last_activity_ms, &a.key).cmp(&(a.last_activity_ms, &b.key)));
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SourceFilter {
    #[default]
    All,
    Wells,
    Imported,
}

impl SourceFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Wells, Self::Imported];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Wells => "Wells",
            Self::Imported => "Imported",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "wells" => Ok(Self::Wells),
            "imported" => Ok(Self::Imported),
            other => Err(format!("unknown source `{other}` (all, wells, imported)")),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FolderFilter {
    #[default]
    Any,
    Under(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryFilter {
    pub source: SourceFilter,
    pub provider: Option<Provider>,
    pub folder: FolderFilter,
    pub query: String,
}

fn under_folder(cwd: Option<&str>, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    cwd.is_some_and(|cwd| {
        let cwd = cwd.trim_end_matches('/');
        folder.is_empty()
            || cwd == folder
            || cwd
                .strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn matches_query(row: &HistoryRow, needle: &str) -> bool {
    let imported = row.imported.as_ref();
    let wells = row.wells.as_ref();
    [
        Some(row.title.as_str()),
        row.cwd.as_deref(),
        row.original_id.as_deref(),
        row.provider.map(Provider::label),
        Some(row.key.kind.as_str()),
        wells.and_then(|w| w.name.as_deref()),
        wells.map(|w| w.session_id.as_str()),
        wells.and_then(|w| w.team_name.as_deref()),
        imported.and_then(|i| i.model.as_deref()),
    ]
    .into_iter()
    .flatten()
    .any(|field| field.to_lowercase().contains(needle))
}

#[must_use]
pub fn filter_rows<'a>(rows: &'a [HistoryRow], filter: &HistoryFilter) -> Vec<&'a HistoryRow> {
    let needle = filter.query.trim().to_lowercase();
    rows.iter()
        .filter(|row| match filter.source {
            SourceFilter::All => true,
            SourceFilter::Wells => row.wells.is_some(),
            SourceFilter::Imported => row.imported.is_some(),
        })
        .filter(|row| filter.provider.is_none_or(|p| row.provider == Some(p)))
        .filter(|row| match &filter.folder {
            FolderFilter::Any => true,
            FolderFilter::Under(folder) => under_folder(row.cwd.as_deref(), folder),
        })
        .filter(|row| needle.is_empty() || matches_query(row, &needle))
        .collect()
}

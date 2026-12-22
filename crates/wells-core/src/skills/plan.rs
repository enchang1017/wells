use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use super::builtin::{WELLS_SKILL_NAME, is_legacy_wells_hash};
use super::catalog::{Catalog, SkillSource};
use super::ledger::{Ledger, LedgerEntry};
use super::placement::{Placement, Want};
use super::snapshot::TargetDirState;
use super::{Scope, TargetId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Unchanged,
    Update,
    Modified,
    Unmanaged,
    Remove,
    Keep,
    Blocked,
}

impl Action {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Unchanged => "unchanged",
            Self::Update => "update",
            Self::Modified => "modified",
            Self::Unmanaged => "unmanaged",
            Self::Remove => "remove",
            Self::Keep => "keep",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanItem {
    pub action: Action,
    pub name: String,
    pub scope: Scope,
    pub target: Option<TargetId>,
    pub root: PathBuf,
    pub dir: PathBuf,
    pub reason: Option<String>,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    #[serde(skip)]
    pub source: Option<usize>,
    pub delete: Vec<String>,
    pub force: bool,
    pub legacy: bool,
}

impl PlanItem {
    pub const fn label(&self) -> &'static str {
        match self.action {
            Action::Modified if self.force => "replace",
            Action::Modified => "skip",
            Action::Unmanaged => "conflict",
            other => other.as_str(),
        }
    }

    pub const fn writes(&self) -> bool {
        matches!(self.action, Action::Create | Action::Update)
            || matches!(self.action, Action::Modified) && self.force
    }

    pub const fn needs_attention(&self) -> bool {
        match self.action {
            Action::Modified => !self.force,
            Action::Unmanaged | Action::Keep | Action::Blocked => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncPlan {
    pub items: Vec<PlanItem>,
    pub force: bool,
}

impl SyncPlan {
    pub fn needs_attention(&self) -> bool {
        self.items.iter().any(PlanItem::needs_attention)
    }

    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for item in &self.items {
            *counts.entry(item.label()).or_insert(0) += 1;
        }
        counts
    }

    pub fn summary(&self) -> String {
        let order = [
            "create",
            "update",
            "replace",
            "remove",
            "unchanged",
            "skip",
            "conflict",
            "keep",
            "blocked",
        ];
        let counts = self.counts();
        let parts: Vec<String> = order
            .iter()
            .filter_map(|label| counts.get(label).map(|n| format!("{n} {label}")))
            .collect();
        if parts.is_empty() {
            "nothing to sync".to_owned()
        } else {
            parts.join(", ")
        }
    }
}

pub fn plan_sync(
    placements: &[Placement],
    catalog: &Catalog,
    snapshots: &BTreeMap<PathBuf, TargetDirState>,
    ledger: &Ledger,
    force: bool,
) -> SyncPlan {
    let empty = TargetDirState::default();
    let items = placements
        .iter()
        .map(|placement| {
            let dir = placement.root.join(&placement.name);
            let state = snapshots.get(&dir).unwrap_or(&empty);
            let entry = ledger.get(&placement.root, &placement.name);
            let mut item = base_item(placement, dir);
            match &placement.want {
                Want::Install(index) => {
                    let source = &catalog.skills[*index];
                    item.source = Some(*index);
                    item.to_version = Some(source.version.clone());
                    classify_install(&mut item, source, state, entry, force);
                }
                Want::Remove => classify_remove(&mut item, state, entry),
                Want::Blocked(reason) => {
                    item.action = Action::Blocked;
                    item.reason = Some(reason.clone());
                }
            }
            item
        })
        .collect();
    SyncPlan { items, force }
}

fn base_item(placement: &Placement, dir: PathBuf) -> PlanItem {
    PlanItem {
        action: Action::Unchanged,
        name: placement.name.clone(),
        scope: placement.scope,
        target: placement.target,
        root: placement.root.clone(),
        dir: if placement.target.is_some() {
            dir
        } else {
            placement.root.clone()
        },
        reason: None,
        from_version: None,
        to_version: None,
        source: None,
        delete: Vec::new(),
        force: false,
        legacy: false,
    }
}

fn source_files(source: &SkillSource) -> BTreeMap<String, String> {
    source
        .files
        .iter()
        .map(|f| (f.rel.clone(), f.sha256.clone()))
        .collect()
}

fn intact(entry: &LedgerEntry, state: &TargetDirState) -> bool {
    entry
        .files
        .iter()
        .all(|(rel, sha)| state.files.get(rel) == Some(sha))
}

fn stale_files(entry: Option<&LedgerEntry>, source: &SkillSource) -> Vec<String> {
    let wanted = source_files(source);
    entry
        .map(|e| {
            e.files
                .keys()
                .filter(|rel| !wanted.contains_key(*rel))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn is_legacy_wells(name: &str, state: &TargetDirState) -> bool {
    name == WELLS_SKILL_NAME
        && state.files.len() == 1
        && state
            .files
            .get("SKILL.md")
            .is_some_and(|sha| is_legacy_wells_hash(sha))
}

fn classify_install(
    item: &mut PlanItem,
    source: &SkillSource,
    state: &TargetDirState,
    entry: Option<&LedgerEntry>,
    force: bool,
) {
    item.from_version = state.marker.as_ref().map(|m| m.version.clone());
    let (action, reason) = install_action(source, state, entry, item);
    item.action = action;
    item.reason = reason.map(str::to_owned);
    if action == Action::Update || action == Action::Modified {
        item.delete = stale_files(entry, source);
    }
    if action == Action::Modified {
        item.force = force;
        if force {
            item.reason = Some("edited since last sync; backed up, then replaced".to_owned());
        }
    }
}

fn install_action(
    source: &SkillSource,
    state: &TargetDirState,
    entry: Option<&LedgerEntry>,
    item: &mut PlanItem,
) -> (Action, Option<&'static str>) {
    if !state.exists {
        return (Action::Create, None);
    }
    if state.problem.is_some() {
        return (
            Action::Unmanaged,
            Some("contains a symlink or unreadable file; left untouched"),
        );
    }
    if !state
        .marker
        .as_ref()
        .is_some_and(|m| m.is_for(&source.name))
    {
        if is_legacy_wells(&source.name, state) {
            item.legacy = true;
            item.from_version = Some("legacy".to_owned());
            return (Action::Update, Some("installed by an older Wells"));
        }
        return (
            Action::Unmanaged,
            Some("exists and was not created by Wells; left untouched"),
        );
    }
    let Some(entry) = entry.filter(|e| intact(e, state)) else {
        return (
            Action::Modified,
            Some("edited since last sync; --force backs it up and replaces it"),
        );
    };
    if entry.files == source_files(source) && entry.tree_sha256 == source.tree_sha256 {
        (Action::Unchanged, None)
    } else {
        (Action::Update, None)
    }
}

fn classify_remove(item: &mut PlanItem, state: &TargetDirState, entry: Option<&LedgerEntry>) {
    let reason = remove_blocker(&item.name, state, entry);
    match reason {
        Some(reason) => {
            item.action = Action::Keep;
            item.reason = Some(reason.to_owned());
        }
        None => {
            item.action = Action::Remove;
            item.reason = Some("disabled or deleted".to_owned());
            item.delete = entry
                .map(|e| e.files.keys().cloned().collect())
                .unwrap_or_default();
        }
    }
}

fn remove_blocker(
    name: &str,
    state: &TargetDirState,
    entry: Option<&LedgerEntry>,
) -> Option<&'static str> {
    if !state.exists {
        return None;
    }
    if state.problem.is_some() {
        return Some("contains a symlink or unreadable file; left in place");
    }
    if !state.marker.as_ref().is_some_and(|m| m.is_for(name)) {
        return Some("no longer carries the Wells marker; left in place");
    }
    match entry {
        Some(e) if intact(e, state) => None,
        _ => Some("edited since last sync; left in place"),
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use super::journal::{JournalEntry, JournalWriter, write_bytes_atomic};
use super::json_target::{self, JsonFile};
use super::layout_port::{LayoutPort, LayoutWrite};
use super::paths::MigrateEnv;
use super::plan::{Change, Group, ItemStatus, JsonTarget, Plan, PlanItem};
use super::spaces::space_folder;

const LAYOUT_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOptions {
    pub groups: BTreeSet<Group>,
    pub overwrite: bool,
    pub now_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedItem {
    pub group: Group,
    pub key: String,
    pub status: ItemStatus,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedItem {
    pub group: Group,
    pub key: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ApplyReport {
    pub journal: Option<PathBuf>,
    pub applied: Vec<String>,
    pub skipped: Vec<SkippedItem>,
    pub failed: Vec<FailedItem>,
}

struct Run<'a> {
    state_dir: &'a Path,
    now_ms: u64,
    writer: Option<JournalWriter>,
    report: ApplyReport,
}

impl Run<'_> {
    fn writer(&mut self) -> Result<&mut JournalWriter, String> {
        if self.writer.is_none() {
            let writer = JournalWriter::create(self.state_dir, self.now_ms)?;
            self.report.journal = Some(writer.dir.clone());
            self.writer = Some(writer);
        }
        self.writer
            .as_mut()
            .ok_or_else(|| "journal unavailable".to_owned())
    }

    fn fail(&mut self, items: &[&PlanItem], error: &str) {
        self.report
            .failed
            .extend(items.iter().map(|item| FailedItem {
                group: item.group,
                key: item.key.clone(),
                error: error.to_owned(),
            }));
    }

    fn succeed(&mut self, items: &[&PlanItem]) {
        self.report
            .applied
            .extend(items.iter().map(|item| item.key.clone()));
    }
}

pub fn apply_plan(
    plan: &Plan,
    env: &MigrateEnv,
    options: &ApplyOptions,
    port: Option<&mut dyn LayoutPort>,
) -> ApplyReport {
    let mut run = Run {
        state_dir: &env.wells.state_dir,
        now_ms: options.now_ms,
        writer: None,
        report: ApplyReport::default(),
    };
    let selected: Vec<&PlanItem> = plan
        .items
        .iter()
        .filter(|item| options.groups.contains(&item.group))
        .collect();
    let (todo, skipped): (Vec<&PlanItem>, Vec<&PlanItem>) = selected
        .into_iter()
        .partition(|item| item.will_apply(&options.groups, options.overwrite));
    run.report.skipped = skipped.into_iter().map(skipped_item).collect();
    apply_files(&mut run, &todo, env);
    apply_spaces(&mut run, &todo, port);
    run.report
}

fn skipped_item(item: &PlanItem) -> SkippedItem {
    SkippedItem {
        group: item.group,
        key: item.key.clone(),
        status: item.status,
        reason: item.reason.clone(),
    }
}

fn apply_files(run: &mut Run<'_>, todo: &[&PlanItem], env: &MigrateEnv) {
    let mut json_edits: BTreeMap<(JsonTarget, PathBuf), Vec<&PlanItem>> = BTreeMap::new();
    for item in todo {
        match &item.change {
            Some(Change::File { path, contents }) => {
                let result = write_tracked(run, path, contents.as_bytes(), vec![item.key.clone()]);
                match result {
                    Ok(()) => run.succeed(&[item]),
                    Err(err) => run.fail(&[item], &err),
                }
            }
            Some(Change::Json { target, .. }) => {
                let path = match target {
                    JsonTarget::Preferences => env.wells.preferences_path.clone(),
                    JsonTarget::Keymap => env.wells.keymap_path.clone(),
                };
                json_edits.entry((*target, path)).or_default().push(item);
            }
            Some(Change::Space(_)) | None => {}
        }
    }
    for ((target, path), items) in json_edits {
        match merged_json(&path, target, &items) {
            Ok(contents) => {
                let keys = items.iter().map(|item| item.key.clone()).collect();
                match write_tracked(run, &path, contents.as_bytes(), keys) {
                    Ok(()) => run.succeed(&items),
                    Err(err) => run.fail(&items, &err),
                }
            }
            Err(err) => run.fail(&items, &err),
        }
    }
}

fn merged_json(path: &Path, target: JsonTarget, items: &[&PlanItem]) -> Result<String, String> {
    let existing = match json_target::load(path) {
        JsonFile::Missing => None,
        JsonFile::Present(root) => Some(root),
        JsonFile::Unreadable(err) => return Err(format!("{err}; nothing was written")),
    };
    let edits: Vec<(String, Value)> = items
        .iter()
        .filter_map(|item| match &item.change {
            Some(Change::Json { key, value, .. }) => Some((key.clone(), value.clone())),
            _ => None,
        })
        .collect();
    Ok(json_target::render(&json_target::merge(
        existing, target, &edits,
    )))
}

fn write_tracked(
    run: &mut Run<'_>,
    path: &Path,
    contents: &[u8],
    keys: Vec<String>,
) -> Result<(), String> {
    let before = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let writer = run.writer()?;
    let before_name = before
        .as_deref()
        .map(|bytes| writer.keep_bytes("before", bytes))
        .transpose()?;
    let after_name = writer.keep_bytes("after", contents)?;
    writer.push(JournalEntry::File {
        path: path.to_path_buf(),
        existed: before.is_some(),
        before: before_name,
        after: after_name,
        keys,
        restored: false,
    })?;
    if let Err(err) = write_bytes_atomic(path, contents) {
        writer.journal.entries.pop();
        writer.save()?;
        return Err(err);
    }
    Ok(())
}

fn apply_spaces(run: &mut Run<'_>, todo: &[&PlanItem], port: Option<&mut dyn LayoutPort>) {
    let spaces: Vec<&PlanItem> = todo
        .iter()
        .copied()
        .filter(|item| matches!(item.change, Some(Change::Space(_))))
        .collect();
    if spaces.is_empty() {
        return;
    }
    let Some(port) = port else {
        run.fail(
            &spaces,
            "importing Spaces needs the Wells daemon; start it with `wells server start`",
        );
        return;
    };
    for _ in 0..LAYOUT_ATTEMPTS {
        match try_add_spaces(port, &spaces) {
            Ok(Attempt::Stored(added, present)) => {
                record_spaces(run, &added, present);
                return;
            }
            Ok(Attempt::Conflict) => continue,
            Err(err) => {
                run.fail(&spaces, &err);
                return;
            }
        }
    }
    run.fail(
        &spaces,
        "the shared layout kept changing; run the import again",
    );
}

enum Attempt<'a> {
    Stored(Vec<(&'a PlanItem, String)>, Vec<&'a PlanItem>),
    Conflict,
}

fn try_add_spaces<'a>(
    port: &mut dyn LayoutPort,
    spaces: &[&'a PlanItem],
) -> Result<Attempt<'a>, String> {
    let (revision, document) = port.get()?;
    let Some(Value::Object(mut document)) = document else {
        return Err("Wells has no shared layout yet: open Wells.app once and retry".to_owned());
    };
    let Some(Value::Array(existing)) = document.get_mut("spaces") else {
        return Err(
            "the shared layout has no Spaces list; open Wells.app once and retry".to_owned(),
        );
    };
    let mut folders: BTreeSet<String> = existing.iter().filter_map(space_folder).collect();
    let mut added = Vec::new();
    let mut present = Vec::new();
    for item in spaces {
        let Some(Change::Space(space)) = &item.change else {
            continue;
        };
        let folder = space_folder(space).unwrap_or_default();
        if !folders.insert(folder) {
            present.push(*item);
            continue;
        }
        let id = space.get("id").and_then(Value::as_str).unwrap_or_default();
        added.push((*item, id.to_owned()));
        existing.push(space.clone());
    }
    if added.is_empty() {
        return Ok(Attempt::Stored(added, present));
    }
    match port.update(revision, Value::Object(document))? {
        LayoutWrite::Stored(_) => Ok(Attempt::Stored(added, present)),
        LayoutWrite::Conflict => Ok(Attempt::Conflict),
    }
}

fn record_spaces(run: &mut Run<'_>, added: &[(&PlanItem, String)], present: Vec<&PlanItem>) {
    run.report
        .skipped
        .extend(present.into_iter().map(|item| SkippedItem {
            group: item.group,
            key: item.key.clone(),
            status: ItemStatus::AlreadyPresent,
            reason: "a Space for this folder appeared before the import".to_owned(),
        }));
    if added.is_empty() {
        return;
    }
    let items: Vec<&PlanItem> = added.iter().map(|(item, _)| *item).collect();
    let entry = JournalEntry::Spaces {
        ids: added.iter().map(|(_, id)| id.clone()).collect(),
        keys: items.iter().map(|item| item.key.clone()).collect(),
        restored: false,
    };
    match run.writer().and_then(|writer| writer.push(entry)) {
        Ok(()) => run.succeed(&items),
        Err(err) => run.fail(
            &items,
            &format!(
                "Spaces were added but the journal could not be saved ({err}); remove them by hand"
            ),
        ),
    }
}

use std::fs;
use std::path::{Path, PathBuf};

use super::catalog::{Catalog, SkillSource};
use super::fsio::{
    contained_path, copy_tree, prune_empty_dirs, remove_file_if_present, write_atomic,
};
use super::ledger::{Ledger, LedgerEntry, save_ledger};
use super::marker::{MANAGED_BY, MARKER_FILE, Marker};
use super::plan::{Action, PlanItem, SyncPlan};
use super::project::update_git_exclude;
use super::{Scope, SkillsEnv};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    Skipped,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub item: PlanItem,
    pub outcome: ApplyOutcome,
    pub backup: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub results: Vec<ApplyResult>,
    pub warnings: Vec<String>,
}

impl ApplyReport {
    pub fn failures(&self) -> impl Iterator<Item = (&PlanItem, &str)> {
        self.results.iter().filter_map(|r| match &r.outcome {
            ApplyOutcome::Failed(err) => Some((&r.item, err.as_str())),
            _ => None,
        })
    }
}

pub struct ApplyContext<'a> {
    pub env: &'a SkillsEnv,
    pub catalog: &'a Catalog,
    pub now_ms: u64,
}

pub fn apply_sync(plan: &SyncPlan, ctx: &ApplyContext<'_>, ledger: &mut Ledger) -> ApplyReport {
    let mut report = ApplyReport::default();
    for item in &plan.items {
        let result = apply_item(item, ctx, ledger);
        let (outcome, backup) = match result {
            Ok(Some(backup)) => (ApplyOutcome::Applied, backup),
            Ok(None) => (ApplyOutcome::Skipped, None),
            Err(err) => (ApplyOutcome::Failed(err), None),
        };
        if outcome == ApplyOutcome::Applied
            && let Err(err) = save_ledger(&ctx.env.ledger_path(), ledger)
        {
            report.warnings.push(err);
        }
        report.results.push(ApplyResult {
            item: item.clone(),
            outcome,
            backup,
        });
    }
    if let Some(warning) = exclude_project_dirs(&report, ctx.catalog) {
        report.warnings.push(warning);
    }
    report
}

type Applied = Result<Option<Option<PathBuf>>, String>;

fn apply_item(item: &PlanItem, ctx: &ApplyContext<'_>, ledger: &mut Ledger) -> Applied {
    if item.writes() {
        let source = item
            .source
            .and_then(|i| ctx.catalog.skills.get(i))
            .ok_or("the source skill is no longer in the catalog")?;
        let backup = if item.force {
            Some(backup_dir(item, ctx)?)
        } else {
            None
        };
        write_skill(item, source, ctx, ledger)?;
        return Ok(Some(backup));
    }
    if item.action == Action::Remove {
        remove_skill(item)?;
        ledger.remove(&item.root, &item.name);
        return Ok(Some(None));
    }
    Ok(None)
}

fn backup_dir(item: &PlanItem, ctx: &ApplyContext<'_>) -> Result<PathBuf, String> {
    let target = item.target.map_or("project", |t| t.as_str());
    let dest = ctx
        .env
        .backups_dir()
        .join(ctx.now_ms.to_string())
        .join(target)
        .join(&item.name);
    copy_tree(&item.dir, &dest)?;
    Ok(dest)
}

fn marker_for(item: &PlanItem, source: &SkillSource) -> Marker {
    Marker {
        managed_by: MANAGED_BY.to_owned(),
        name: item.name.clone(),
        scope: source.scope,
        source: source.origin.display().to_string(),
        version: source.version.clone(),
        tree_sha256: source.tree_sha256.clone(),
    }
}

fn write_skill(
    item: &PlanItem,
    source: &SkillSource,
    ctx: &ApplyContext<'_>,
    ledger: &mut Ledger,
) -> Result<(), String> {
    let marker = marker_for(item, source).encode();
    let marker_path = item.dir.join(MARKER_FILE);
    if !item.dir.exists() {
        fs::create_dir_all(&item.dir)
            .map_err(|err| format!("cannot create {}: {err}", item.dir.display()))?;
        write_atomic(&marker_path, &marker, false)?;
    }
    for file in &source.files {
        let bytes = source.read_file(&file.rel)?;
        write_atomic(
            &contained_path(&item.dir, &file.rel)?,
            &bytes,
            file.executable,
        )?;
    }
    delete_files(&item.dir, &item.delete)?;
    write_atomic(&marker_path, &marker, false)?;
    ledger.upsert(LedgerEntry {
        target_root: item.root.clone(),
        name: item.name.clone(),
        scope: source.scope,
        version: source.version.clone(),
        tree_sha256: source.tree_sha256.clone(),
        files: source
            .files
            .iter()
            .map(|f| (f.rel.clone(), f.sha256.clone()))
            .collect(),
        written_at_ms: ctx.now_ms,
    });
    Ok(())
}

fn delete_files(dir: &Path, rels: &[String]) -> Result<(), String> {
    for rel in rels {
        let path = contained_path(dir, rel)?;
        remove_file_if_present(&path)?;
        if let Some(parent) = path.parent() {
            prune_empty_dirs(parent, dir);
        }
    }
    Ok(())
}

fn remove_skill(item: &PlanItem) -> Result<(), String> {
    if !item.dir.exists() {
        return Ok(());
    }
    delete_files(&item.dir, &item.delete)?;
    remove_file_if_present(&item.dir.join(MARKER_FILE))?;
    let _ = fs::remove_dir(&item.dir);
    Ok(())
}

fn exclude_project_dirs(report: &ApplyReport, catalog: &Catalog) -> Option<String> {
    let repo = catalog.project_root.as_deref()?;
    let lines: Vec<String> = report
        .results
        .iter()
        .filter(|r| r.item.scope == Scope::Project && r.item.target.is_some())
        .filter(|r| r.item.writes() || r.item.action == Action::Unchanged)
        .filter(|r| r.outcome != ApplyOutcome::Skipped || r.item.action == Action::Unchanged)
        .filter_map(|r| r.item.dir.strip_prefix(repo).ok())
        .map(|rel| format!("/{}/", rel.display()))
        .collect();
    if lines.is_empty() {
        return None;
    }
    update_git_exclude(repo, &lines).err()
}

pub fn copy_skill_folder(source: &SkillSource, dest: &Path) -> Result<(), String> {
    if fs::symlink_metadata(dest).is_ok() {
        return Err(format!("{} already exists", dest.display()));
    }
    for file in &source.files {
        let bytes = source.read_file(&file.rel)?;
        write_atomic(&contained_path(dest, &file.rel)?, &bytes, file.executable)?;
    }
    Ok(())
}

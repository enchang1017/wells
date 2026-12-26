use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use wells_core::skills::{
    Action, ApplyReport, PlacementFilter, PlanItem, SyncRequest, TargetId, WELLS_SKILL_NAME,
    compute_plan, run_sync, status_for,
};

use wells_core::BINARY_VERSION;

use super::SkillTarget;
use super::context::{Ctx, targets};
use super::legacy::{EMBEDDED_SKILL_MD, print_json};
use super::render::{plan_json, print_plan, report_ok};

pub struct SyncArgs {
    pub target: SkillTarget,
    pub only: Vec<String>,
    pub dry_run: bool,
    pub force: bool,
    pub cwd: Option<PathBuf>,
    pub json: bool,
}

pub fn sync(args: &SyncArgs) -> Result<bool, String> {
    let ctx = Ctx::resolve(args.cwd.as_deref())?;
    let request = SyncRequest {
        project_root: ctx.project_root.clone(),
        filter: PlacementFilter {
            targets: targets(args.target),
            only: args.only.iter().cloned().collect(),
            scopes: BTreeSet::new(),
        },
        force: args.force,
        dry_run: args.dry_run,
    };
    let outcome = run_sync(&ctx.env, &request)?;
    for name in &args.only {
        if outcome.loaded.catalog.find(name, None).is_none()
            && !outcome.plan.items.iter().any(|i| &i.name == name)
        {
            eprintln!("warning: no skill named {name}");
        }
    }
    let report = outcome.report.as_ref();
    if args.json {
        print_json(&plan_json(&outcome.plan, args.dry_run, report));
    } else {
        print_plan(&ctx, &outcome.plan, report);
    }
    Ok(!outcome.plan.needs_attention() && report_ok(report))
}

fn install_status(item: &PlanItem) -> &'static str {
    match item.action {
        Action::Create => "installed",
        Action::Update => "updated",
        Action::Unchanged => "unchanged",
        Action::Modified => "skipped",
        _ => "conflict",
    }
}

fn install_entry(item: &PlanItem) -> Value {
    json!({
        "target": item.target.map_or("project", |t| t.as_str()),
        "path": item.dir.join("SKILL.md"),
        "status": install_status(item),
        "bytes": EMBEDDED_SKILL_MD.len(),
        "reason": item.reason,
    })
}

pub fn install(target: SkillTarget, dry_run: bool, as_json: bool) -> Result<bool, String> {
    if target == SkillTarget::Hermes {
        return Err(
            "use `wells skill sync --target hermes --hermes-profile <name>` for Hermes".to_owned(),
        );
    }
    let ctx = Ctx::resolve(None)?;
    let request = SyncRequest {
        project_root: None,
        filter: PlacementFilter {
            targets: targets(target),
            only: [WELLS_SKILL_NAME.to_owned()].into_iter().collect(),
            scopes: BTreeSet::new(),
        },
        force: false,
        dry_run,
    };
    let outcome = run_sync(&ctx.env, &request)?;
    let entries: Vec<Value> = outcome.plan.items.iter().map(install_entry).collect();
    if as_json {
        print_json(&json!({
            "dry_run": dry_run,
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "results": entries,
        }));
    } else {
        print_install_lines(&outcome.plan.items, dry_run);
    }
    print_failures(outcome.report.as_ref());
    Ok(!outcome.plan.needs_attention() && report_ok(outcome.report.as_ref()))
}

fn print_install_lines(items: &[PlanItem], dry_run: bool) {
    let prefix = if dry_run { "dry-run " } else { "" };
    for item in items {
        println!(
            "[{prefix}{}] {} -> {} ({} bytes)",
            install_status(item),
            item.target.map_or("project", |t| t.as_str()),
            item.dir.join("SKILL.md").display(),
            EMBEDDED_SKILL_MD.len()
        );
        if let Some(reason) = item.reason.as_ref().filter(|_| item.needs_attention()) {
            eprintln!("note: {} {}: {reason}", item.name, item.dir.display());
        }
    }
}

fn print_failures(report: Option<&ApplyReport>) {
    if let Some(report) = report {
        for (item, err) in report.failures() {
            eprintln!("error: {} {}: {err}", item.name, item.dir.display());
        }
    }
}

pub fn status(target: SkillTarget, as_json: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve(None)?;
    let loaded = ctx.load()?;
    let filter = PlacementFilter {
        targets: targets(target),
        only: BTreeSet::new(),
        scopes: BTreeSet::new(),
    };
    let plan = compute_plan(&ctx.env, &loaded, &filter, false);
    let wanted = targets(target);
    let wells_rows = wells_rows(&ctx, &plan.items, &wanted, &loaded.config);
    let other_rows: Vec<Value> = plan
        .items
        .iter()
        .filter(|i| i.name != WELLS_SKILL_NAME && i.target.is_some())
        .map(skill_row)
        .collect();
    if as_json {
        print_json(&json!({
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "current_version": BINARY_VERSION,
            "targets": wells_rows,
            "skills": other_rows,
        }));
    } else {
        print_status_lines(&wells_rows, &other_rows);
    }
    Ok(true)
}

fn wells_rows(
    ctx: &Ctx,
    items: &[PlanItem],
    wanted: &BTreeSet<TargetId>,
    config: &wells_core::skills::SkillsConfig,
) -> Vec<Value> {
    wanted
        .iter()
        .map(|target| {
            let item = items
                .iter()
                .find(|i| i.name == WELLS_SKILL_NAME && i.target == Some(*target));
            let dir = ctx.env.global_root(*target).join(WELLS_SKILL_NAME);
            let path = dir.join("SKILL.md");
            let status = status_for(item, config.target_enabled(*target));
            let bytes = fs::metadata(&path).ok().map(|m| m.len());
            json!({
                "target": target.as_str(),
                "path": path,
                "status": status.legacy_status(),
                "installed_version": item.and_then(|i| i.from_version.clone()),
                "bytes": bytes,
            })
        })
        .collect()
}

fn skill_row(item: &PlanItem) -> Value {
    json!({
        "name": item.name,
        "scope": item.scope.as_str(),
        "target": item.target.map(|t| t.as_str()),
        "path": item.dir,
        "status": status_for(Some(item), true).legacy_status(),
    })
}

fn installed_note(row: &Value) -> String {
    let version = row["installed_version"].as_str();
    match (row["status"].as_str(), version) {
        (Some("outdated"), Some("legacy")) => " installed by an older Wells".to_owned(),
        (Some("outdated"), Some(v)) => format!(" installed {v}"),
        (Some("modified"), Some(v)) => format!(" edited after {v}; not updated automatically"),
        _ => String::new(),
    }
}

fn print_status_lines(wells: &[Value], others: &[Value]) {
    println!("wells (built-in {BINARY_VERSION})");
    for row in wells {
        let size = row["bytes"]
            .as_u64()
            .map_or_else(|| "not installed".to_owned(), |n| format!("{n} bytes"));
        println!(
            "[{}] {} -> {} ({size}){}",
            row["status"].as_str().unwrap_or("-"),
            row["target"].as_str().unwrap_or("-"),
            row["path"].as_str().unwrap_or("-"),
            installed_note(row),
        );
    }
    let has = |status: &str| wells.iter().any(|r| r["status"].as_str() == Some(status));
    if has("outdated") || has("modified") {
        println!(
            "run `wells skill sync --only wells` to update outdated copies; use --force to back up and replace modified ones"
        );
    }
    for row in others {
        println!(
            "[{}] {} {} -> {}",
            row["status"].as_str().unwrap_or("-"),
            row["name"].as_str().unwrap_or("-"),
            row["target"].as_str().unwrap_or("-"),
            row["path"].as_str().unwrap_or("-"),
        );
    }
}

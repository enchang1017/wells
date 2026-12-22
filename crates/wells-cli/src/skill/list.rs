use std::path::PathBuf;

use serde_json::{Map, Value, json};
use wells_core::skills::{
    Loaded, PlacementFilter, PlanItem, Scope, SkillKind, SkillSource, SyncPlan, TargetId,
    TargetStatus, TrustState, compute_plan, status_for,
};

use super::ScopeArg;
use super::context::Ctx;
use super::legacy::print_json;

fn scope_of(arg: ScopeArg) -> Scope {
    match arg {
        ScopeArg::Builtin => Scope::Builtin,
        ScopeArg::Personal => Scope::Personal,
        ScopeArg::Project => Scope::Project,
    }
}

pub(super) fn trust_state(loaded: &Loaded, source: &SkillSource) -> Option<TrustState> {
    let repo = loaded.catalog.project_root.as_deref()?;
    (source.scope == Scope::Project)
        .then(|| loaded.trust.state(repo, &source.name, &source.tree_sha256))
}

pub(super) fn enabled_label(loaded: &Loaded, source: &SkillSource) -> &'static str {
    if !source.is_valid() {
        return "invalid";
    }
    if !loaded.config.is_enabled(&source.name) {
        return "no";
    }
    match trust_state(loaded, source) {
        Some(TrustState::Untrusted) => "untrusted",
        Some(TrustState::Changed) => "changed",
        _ => "yes",
    }
}

fn item_for<'a>(
    plan: &'a SyncPlan,
    source: &SkillSource,
    target: TargetId,
) -> Option<&'a PlanItem> {
    plan.items
        .iter()
        .find(|i| i.name == source.name && i.scope == source.scope && i.target == Some(target))
}

pub(super) fn statuses(
    loaded: &Loaded,
    plan: &SyncPlan,
    source: &SkillSource,
) -> Vec<(TargetId, TargetStatus, Option<PathBuf>)> {
    TargetId::ALL
        .into_iter()
        .map(|target| {
            let item = item_for(plan, source, target);
            let status = status_for(item, loaded.config.target_enabled(target));
            (target, status, item.map(|i| i.dir.clone()))
        })
        .collect()
}

pub(super) fn overview(ctx: &Ctx) -> Result<(Loaded, SyncPlan), String> {
    let loaded = ctx.load()?;
    let plan = compute_plan(&ctx.env, &loaded, &PlacementFilter::default(), false);
    Ok((loaded, plan))
}

pub fn ls(
    scope: Option<ScopeArg>,
    workflows: bool,
    cwd: Option<PathBuf>,
    json: bool,
) -> Result<bool, String> {
    let ctx = Ctx::resolve(cwd.as_deref())?;
    let (loaded, plan) = overview(&ctx)?;
    let rows: Vec<&SkillSource> = loaded
        .catalog
        .skills
        .iter()
        .filter(|s| scope.is_none_or(|sc| s.scope == scope_of(sc)))
        .filter(|s| !workflows || s.kind == SkillKind::Workflow)
        .collect();
    if json {
        let skills: Vec<Value> = rows
            .iter()
            .map(|s| source_json(&loaded, &plan, s))
            .collect();
        print_json(&json!({"project_root": loaded.catalog.project_root, "skills": skills}));
        return Ok(true);
    }
    println!(
        "{:<15} {:<9} {:<9} {:<10} {:<8} {:<9} {:<9} AGY",
        "NAME", "KIND", "SCOPE", "ENABLED", "AGENTS", "CLAUDE", "CODEX"
    );
    for source in rows {
        print_row(&loaded, &plan, source);
    }
    Ok(true)
}

fn print_row(loaded: &Loaded, plan: &SyncPlan, source: &SkillSource) {
    let cells: Vec<&str> = statuses(loaded, plan, source)
        .iter()
        .map(|(_, status, _)| status.label())
        .collect();
    println!(
        "{:<15} {:<9} {:<9} {:<10} {:<8} {:<9} {:<9} {}",
        source.name,
        source.kind.as_str(),
        source.scope.label(),
        enabled_label(loaded, source),
        cells[0],
        cells[1],
        cells[2],
        cells[3]
    );
    if let Some(reason) = &source.invalid {
        println!("  (invalid: {reason})");
    }
    if source.scope == Scope::Project {
        let repo = loaded
            .catalog
            .project_root
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let shadows = if loaded.catalog.shadows_personal(source) {
            "yes"
        } else {
            "no"
        };
        println!("  (project: {repo}; shadows personal: {shadows})");
    }
}

pub(super) fn source_json(loaded: &Loaded, plan: &SyncPlan, source: &SkillSource) -> Value {
    let mut targets = Map::new();
    for (target, status, dir) in statuses(loaded, plan, source) {
        targets.insert(
            target.as_str().to_owned(),
            json!({"status": status.label(), "path": dir}),
        );
    }
    json!({
        "name": source.name,
        "kind": source.kind.as_str(),
        "scope": source.scope.as_str(),
        "enabled": loaded.config.is_enabled(&source.name),
        "state": enabled_label(loaded, source),
        "trust": trust_state(loaded, source).map(|t| t.as_str()),
        "invalid": source.invalid,
        "description": source.description,
        "source": source.origin,
        "tree_sha256": source.tree_sha256,
        "shadows_personal": loaded.catalog.shadows_personal(source),
        "targets": targets,
    })
}

pub fn show(name: &str, cwd: Option<PathBuf>, json: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve(cwd.as_deref())?;
    let (loaded, plan) = overview(&ctx)?;
    let source = loaded
        .catalog
        .find(name, None)
        .ok_or_else(|| format!("no skill named {name} (see `wells skill ls`)"))?;
    let skill_md = source
        .read_file("SKILL.md")
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if json {
        let mut value = source_json(&loaded, &plan, source);
        value["files"] = json!(source.files.iter().map(|f| json!({"path": f.rel, "bytes": f.size, "executable": f.executable, "sha256": f.sha256})).collect::<Vec<_>>());
        value["skill_md"] = json!(skill_md);
        print_json(&value);
        return Ok(true);
    }
    print_show(&ctx, &loaded, &plan, source, &skill_md);
    Ok(true)
}

fn kib(bytes: u64) -> String {
    format!("{:.1} KiB", bytes as f64 / 1024.0)
}

fn print_show(ctx: &Ctx, loaded: &Loaded, plan: &SyncPlan, source: &SkillSource, skill_md: &str) {
    let origin = match source.scope {
        Scope::Builtin => "built into Wells".to_owned(),
        _ => source.origin.display().to_string(),
    };
    println!("{} ({}, {origin})", source.name, source.scope.label());
    println!("description: {}", source.description);
    if let Some(reason) = &source.invalid {
        println!("invalid: {reason}");
    }
    println!("tree sha256: {}", source.tree_sha256);
    let files: Vec<String> = source
        .files
        .iter()
        .map(|f| {
            let exec = if f.executable { ", executable" } else { "" };
            format!("{} ({}{exec})", f.rel, kib(f.size))
        })
        .collect();
    println!("files: {}", files.join(", "));
    if let Some(state) = trust_state(loaded, source) {
        println!("trust: {}", state.as_str());
    }
    for (target, status, dir) in statuses(loaded, plan, source) {
        let place = dir.map(|d| ctx.short(&d)).unwrap_or_default();
        println!("{:<8} {:<11} {place}", target.as_str(), status.label());
    }
    println!("--- SKILL.md ---");
    print!("{skill_md}");
    if !skill_md.ends_with('\n') {
        println!();
    }
}

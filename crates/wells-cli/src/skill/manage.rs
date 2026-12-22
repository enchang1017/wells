use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use wells_core::skills::{
    PlacementFilter, Scope, SyncRequest, TrustRecord, check_sha_prefix, copy_skill_folder,
    is_reserved_name, load_config, now_ms, project_skills_dir, run_sync, save_config,
    scan_dir_source, validate_custom_name,
};

use super::OnOff;
use super::context::Ctx;
use super::legacy::print_json;
use super::render::{print_plan, report_ok};

pub struct AddArgs {
    pub folder: PathBuf,
    pub project: bool,
    pub name: Option<String>,
    pub no_sync: bool,
    pub cwd: Option<PathBuf>,
}

fn folder_name(folder: &Path) -> Result<String, String> {
    let canonical = folder
        .canonicalize()
        .map_err(|err| format!("cannot open {}: {err}", folder.display()))?;
    canonical
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{} has no folder name; pass --name", folder.display()))
}

fn dest_root(ctx: &Ctx, project: bool) -> Result<PathBuf, String> {
    if !project {
        return Ok(ctx.env.personal_dir.clone());
    }
    ctx.project_root
        .as_deref()
        .map(project_skills_dir)
        .ok_or_else(|| "cannot find the project folder".to_owned())
}

pub fn add(args: &AddArgs) -> Result<bool, String> {
    let ctx = Ctx::resolve(args.cwd.as_deref())?;
    let name = match &args.name {
        Some(name) => name.clone(),
        None => folder_name(&args.folder)?,
    };
    validate_custom_name(&name)?;
    let scope = if args.project {
        Scope::Project
    } else {
        Scope::Personal
    };
    let source = scan_dir_source(&args.folder, &name, scope);
    if let Some(reason) = &source.invalid {
        return Err(format!(
            "{} cannot be added: {reason}",
            args.folder.display()
        ));
    }
    let dest = dest_root(&ctx, args.project)?.join(&name);
    copy_skill_folder(&source, &dest)?;
    println!("added {name} ({}) at {}", scope.label(), ctx.short(&dest));
    if args.project {
        println!(
            "project skills sync only after you trust them: wells skill show {name}, then wells skill trust {name} --sha <first 8+ chars>"
        );
        return Ok(true);
    }
    if args.no_sync {
        return Ok(true);
    }
    sync_only(&ctx, &name, Scope::Personal)
}

fn sync_only(ctx: &Ctx, name: &str, scope: Scope) -> Result<bool, String> {
    let request = SyncRequest {
        project_root: ctx.project_root.clone(),
        filter: PlacementFilter {
            targets: BTreeSet::new(),
            only: [name.to_owned()].into_iter().collect(),
            scopes: [scope].into_iter().collect(),
        },
        force: false,
        dry_run: false,
    };
    let outcome = run_sync(&ctx.env, &request)?;
    print_plan(ctx, &outcome.plan, outcome.report.as_ref());
    Ok(!outcome.plan.needs_attention() && report_ok(outcome.report.as_ref()))
}

pub fn remove(name: &str, project: bool, yes: bool, cwd: Option<PathBuf>) -> Result<bool, String> {
    if is_reserved_name(name) {
        return Err(format!(
            "{name} is built into Wells; use `wells skill disable {name}` instead"
        ));
    }
    let ctx = Ctx::resolve(cwd.as_deref())?;
    let scope = if project {
        Scope::Project
    } else {
        Scope::Personal
    };
    let source = dest_root(&ctx, project)?.join(name);
    if fs::symlink_metadata(&source).is_err() {
        return Err(format!(
            "no {} skill named {name} at {}",
            scope.label(),
            ctx.short(&source)
        ));
    }
    if !yes {
        return Err(format!(
            "this deletes {} and the copies Wells wrote for it; run again with --yes",
            ctx.short(&source)
        ));
    }
    fs::remove_dir_all(&source)
        .map_err(|err| format!("cannot remove {}: {err}", source.display()))?;
    println!("removed {}", ctx.short(&source));
    if project && let Some(repo) = ctx.project_root.as_deref() {
        let store = wells_core::skills::TrustStore::load(&ctx.env.trust_path())?;
        store.untrusted(repo, name).save(&ctx.env.trust_path())?;
    }
    sync_only(&ctx, name, scope)
}

pub fn set_enabled(name: &str, enabled: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve(None)?;
    let (config, _) = load_config(&ctx.env.config_path);
    save_config(&ctx.env.config_path, &config.with_enabled(name, enabled))?;
    let verb = if enabled { "enabled" } else { "disabled" };
    println!("{verb} {name}; run `wells skill sync` to apply");
    Ok(true)
}

pub fn trust(name: &str, sha: &str, cwd: Option<PathBuf>) -> Result<bool, String> {
    let ctx = Ctx::resolve(cwd.as_deref())?;
    let loaded = ctx.load()?;
    let source = loaded
        .catalog
        .find(name, Some(Scope::Project))
        .ok_or_else(|| format!("no project skill named {name} in this folder"))?;
    if let Some(reason) = &source.invalid {
        return Err(format!("{name} is invalid and cannot be trusted: {reason}"));
    }
    check_sha_prefix(sha, &source.tree_sha256)?;
    let repo = loaded.catalog.project_root.clone().unwrap_or_default();
    let store = loaded.trust.trusted(TrustRecord {
        repo_root: repo.clone(),
        name: name.to_owned(),
        tree_sha256: source.tree_sha256.clone(),
        trusted_at_ms: now_ms(),
    });
    store.save(&ctx.env.trust_path())?;
    println!(
        "trusted {name} in {}; run `wells skill sync` to copy it",
        repo.display()
    );
    Ok(true)
}

pub fn untrust(name: &str, sha: Option<&str>, cwd: Option<PathBuf>) -> Result<bool, String> {
    let ctx = Ctx::resolve(cwd.as_deref())?;
    let loaded = ctx.load()?;
    let repo = loaded.catalog.project_root.clone().unwrap_or_default();
    if let (Some(sha), Some(source)) = (sha, loaded.catalog.find(name, Some(Scope::Project))) {
        check_sha_prefix(sha, &source.tree_sha256)?;
    }
    loaded
        .trust
        .untrusted(&repo, name)
        .save(&ctx.env.trust_path())?;
    println!("{name} is no longer trusted in {}", repo.display());
    Ok(true)
}

pub fn set_auto(on: OnOff, as_json: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve(None)?;
    let (config, _) = load_config(&ctx.env.config_path);
    let next = config.with_auto_sync(on == OnOff::On);
    save_config(&ctx.env.config_path, &next)?;
    if as_json {
        print_json(
            &json!({"auto_sync_personal": next.auto_sync_personal, "config": ctx.env.config_path}),
        );
    } else {
        let state = if next.auto_sync_personal { "on" } else { "off" };
        println!("auto-sync personal skills: {state}");
        println!(
            "(it runs only while Wells.app is open; project skills always need `wells skill sync`)"
        );
    }
    Ok(true)
}

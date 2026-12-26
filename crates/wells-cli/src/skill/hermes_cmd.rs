use std::fs;
use std::path::PathBuf;

use clap::Args;
use serde_json::{Value, json};
use wells_core::BINARY_VERSION;
use wells_core::skills::{
    Action, ApplyReport, DEFAULT_HERMES_PROFILE, ENV_WELLS_HERMES_ROOT, HermesTarget, PlanItem,
    SyncPlan, WELLS_SKILL_NAME, default_hermes_root, plan_hermes_sync, resolve_hermes_profile,
    run_hermes_sync, run_hermes_uninstall, status_for,
};

use super::SkillTarget;
use super::context::Ctx;
use super::legacy::{EMBEDDED_SKILL_MD, print_json};
use super::render::{plan_json, print_plan, report_ok};

#[derive(Debug, Clone, Default, PartialEq, Eq, Args)]
pub struct HermesArgs {
    #[arg(
        long,
        value_name = "NAME",
        help = "Hermes profile to write to; required with `--target hermes` (`default` is ~/.hermes itself)"
    )]
    pub hermes_profile: Option<String>,

    #[arg(
        long,
        value_name = "DIR",
        help = "Hermes folder when it is not ~/.hermes (or set WELLS_HERMES_ROOT)"
    )]
    pub hermes_root: Option<PathBuf>,
}

impl HermesArgs {
    pub fn check_target(&self, target: SkillTarget) -> Result<bool, String> {
        let is_hermes = target == SkillTarget::Hermes;
        if !is_hermes && *self != Self::default() {
            return Err("--hermes-profile and --hermes-root need --target hermes".to_owned());
        }
        Ok(is_hermes)
    }

    fn resolve(&self, ctx: &Ctx) -> Result<HermesTarget, String> {
        let name = self.hermes_profile.as_deref().ok_or(
            "--target hermes needs --hermes-profile <name>; Wells never picks a profile for you (use `default` for ~/.hermes itself)",
        )?;
        let from_env = || {
            std::env::var(ENV_WELLS_HERMES_ROOT)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| PathBuf::from(v.trim()))
        };
        let root = self
            .hermes_root
            .clone()
            .or_else(from_env)
            .unwrap_or_else(|| default_hermes_root(&ctx.env.home));
        resolve_hermes_profile(&root, name)
    }
}

pub fn check_only(only: &[String]) -> Result<(), String> {
    match only.iter().find(|name| *name != WELLS_SKILL_NAME) {
        Some(name) => Err(format!(
            "only the built-in `{WELLS_SKILL_NAME}` skill can be synced to Hermes, not `{name}`"
        )),
        None => Ok(()),
    }
}

pub struct SyncOptions<'a> {
    pub only: &'a [String],
    pub force: bool,
    pub dry_run: bool,
    pub json: bool,
}

pub fn sync(args: &HermesArgs, options: &SyncOptions<'_>) -> Result<bool, String> {
    check_only(options.only)?;
    let ctx = Ctx::resolve_global()?;
    let target = args.resolve(&ctx)?;
    let outcome = run_hermes_sync(&ctx.env, &target, options.force, options.dry_run)?;
    let report = outcome.report.as_ref();
    let ok = !outcome.plan.needs_attention() && report_ok(report);
    if options.json {
        print_json(&outcome_json(
            &target,
            &outcome.plan,
            options.dry_run,
            report,
        ));
        return Ok(ok);
    }
    print_plan(&ctx, &outcome.plan, report);
    if ok {
        print!("{}", next_steps(&target.profile));
    }
    Ok(ok)
}

pub fn uninstall(args: &HermesArgs, dry_run: bool, as_json: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve_global()?;
    let target = args.resolve(&ctx)?;
    let outcome = run_hermes_uninstall(&ctx.env, &target, dry_run)?;
    let report = outcome.report.as_ref();
    if as_json {
        print_json(&outcome_json(&target, &outcome.plan, dry_run, report));
    } else if outcome.plan.items.is_empty() {
        println!(
            "not installed: {} does not exist",
            ctx.short(&target.skill_dir())
        );
    } else {
        print_plan(&ctx, &outcome.plan, report);
    }
    Ok(!outcome.plan.needs_attention() && report_ok(report))
}

pub fn status(args: &HermesArgs, as_json: bool) -> Result<bool, String> {
    let ctx = Ctx::resolve_global()?;
    let target = args.resolve(&ctx)?;
    let plan = plan_hermes_sync(&ctx.env, &target, false)?;
    let row = status_row(&target, plan.items.first());
    if as_json {
        print_json(&json!({
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "current_version": BINARY_VERSION,
            "targets": [row],
            "skills": [],
        }));
        return Ok(true);
    }
    println!("wells (built-in {BINARY_VERSION})");
    println!(
        "[{}] hermes:{} -> {}",
        row["status"].as_str().unwrap_or("-"),
        target.profile,
        ctx.short(&target.skill_dir()),
    );
    if let Some(reason) = row["reason"].as_str() {
        println!("  {reason}");
    }
    Ok(true)
}

fn status_word(item: Option<&PlanItem>) -> &'static str {
    match item {
        Some(item) if item.action == Action::Blocked => "blocked",
        _ => status_for(item, true).legacy_status(),
    }
}

fn status_row(target: &HermesTarget, item: Option<&PlanItem>) -> Value {
    let path = target.skill_dir().join("SKILL.md");
    json!({
        "target": "hermes",
        "profile": target.profile,
        "status": status_word(item),
        "installed_version": item.and_then(|i| i.from_version.clone()),
        "bytes": fs::metadata(&path).ok().map(|m| m.len()),
        "path": path,
        "reason": item.and_then(|i| i.reason.clone()),
    })
}

fn outcome_json(
    target: &HermesTarget,
    plan: &SyncPlan,
    dry_run: bool,
    report: Option<&ApplyReport>,
) -> Value {
    let mut value = plan_json(plan, dry_run, report);
    value["hermes_profile"] = json!(target.profile);
    value
}

pub fn next_steps(profile: &str) -> String {
    let hermes = if profile == DEFAULT_HERMES_PROFILE {
        "hermes".to_owned()
    } else {
        format!("hermes -p {profile}")
    };
    format!(
        "next (manual, optional): {hermes} curator lock wells\n                         {hermes} skills list\n"
    )
}

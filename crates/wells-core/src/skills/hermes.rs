use std::path::{Path, PathBuf};

use super::apply::{ApplyContext, ApplyReport, apply_sync};
use super::builtin::{HERMES_EXTRA_FILES, WELLS_FILES, WELLS_SKILL_NAME};
use super::catalog::{Catalog, embedded_source};
use super::hermes_scan::find_name_clash;
use super::ledger::{Ledger, load_ledger};
use super::placement::{Placement, Want};
use super::plan::{Action, PlanItem, SyncPlan, plan_sync};
use super::snapshot::snapshot_placements;
use super::{Scope, SkillsEnv, TargetId, now_ms};

pub const ENV_WELLS_HERMES_ROOT: &str = "WELLS_HERMES_ROOT";
pub const DEFAULT_HERMES_PROFILE: &str = "default";
const PROFILE_MAX_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HermesTarget {
    pub profile: String,
    pub profile_dir: PathBuf,
    pub skills_dir: PathBuf,
}

impl HermesTarget {
    pub fn skill_dir(&self) -> PathBuf {
        self.skills_dir.join(WELLS_SKILL_NAME)
    }
}

#[derive(Debug, Clone)]
pub struct HermesOutcome {
    pub plan: SyncPlan,
    pub report: Option<ApplyReport>,
}

pub fn default_hermes_root(home: &Path) -> PathBuf {
    home.join(".hermes")
}

pub fn resolve_hermes_profile(root: &Path, name: &str) -> Result<HermesTarget, String> {
    validate_profile_name(name)?;
    let root = root
        .canonicalize()
        .map_err(|err| format!("cannot open the Hermes folder {}: {err}", root.display()))?;
    let profile_dir = if name == DEFAULT_HERMES_PROFILE {
        root
    } else {
        root.join("profiles").join(name)
    };
    require_plain_dir(&profile_dir, &format!("Hermes profile `{name}`"))?;
    let skills_dir = profile_dir.join("skills");
    require_plain_dir(
        &skills_dir,
        &format!("the skills folder of Hermes profile `{name}`"),
    )?;
    Ok(HermesTarget {
        profile: name.to_owned(),
        profile_dir,
        skills_dir,
    })
}

fn validate_profile_name(name: &str) -> Result<(), String> {
    let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let valid = name.len() <= PROFILE_MAX_LEN
        && name.bytes().next().is_some_and(word)
        && name.bytes().all(|b| word(b) || b == b'-' || b == b'_');
    if valid {
        return Ok(());
    }
    Err(format!(
        "`{name}` is not a valid Hermes profile name: use 1-{PROFILE_MAX_LEN} lowercase letters, digits, `-` or `_`, starting with a letter or digit"
    ))
}

fn require_plain_dir(path: &Path, what: &str) -> Result<(), String> {
    let real = path.canonicalize().map_err(|err| {
        format!(
            "{what} was not found at {} ({err}); Wells does not create it",
            path.display()
        )
    })?;
    if real != path {
        return Err(format!(
            "{what} at {} leads to {}; Wells only writes to the profile you name, not through a link",
            path.display(),
            real.display()
        ));
    }
    if !real.is_dir() {
        return Err(format!("{what} at {} is not a folder", path.display()));
    }
    Ok(())
}

pub fn plan_hermes_sync(
    env: &SkillsEnv,
    target: &HermesTarget,
    force: bool,
) -> Result<SyncPlan, String> {
    let ledger = load_ledger(&env.ledger_path())?;
    install_plan(env, target, &hermes_catalog(), &ledger, force)
}

pub fn run_hermes_sync(
    env: &SkillsEnv,
    target: &HermesTarget,
    force: bool,
    dry_run: bool,
) -> Result<HermesOutcome, String> {
    let ledger = load_ledger(&env.ledger_path())?;
    let catalog = hermes_catalog();
    let plan = install_plan(env, target, &catalog, &ledger, force)?;
    let report = (!dry_run).then(|| apply(env, &plan, &catalog, ledger));
    Ok(HermesOutcome { plan, report })
}

pub fn run_hermes_uninstall(
    env: &SkillsEnv,
    target: &HermesTarget,
    dry_run: bool,
) -> Result<HermesOutcome, String> {
    refuse_shared_folder(env, target)?;
    let ledger = load_ledger(&env.ledger_path())?;
    let catalog = Catalog::default();
    let plan = uninstall_plan(target, &catalog, &ledger);
    let report = (!dry_run).then(|| {
        let mut report = apply(env, &plan, &catalog, ledger);
        report.warnings.extend(leftover_warning(&plan));
        report
    });
    Ok(HermesOutcome { plan, report })
}

fn hermes_catalog() -> Catalog {
    Catalog {
        skills: vec![embedded_source(
            WELLS_SKILL_NAME,
            WELLS_FILES,
            HERMES_EXTRA_FILES,
        )],
        ..Catalog::default()
    }
}

fn apply(env: &SkillsEnv, plan: &SyncPlan, catalog: &Catalog, ledger: Ledger) -> ApplyReport {
    let mut ledger = ledger;
    let ctx = ApplyContext {
        env,
        catalog,
        now_ms: now_ms(),
    };
    apply_sync(plan, &ctx, &mut ledger)
}

fn raw_plan(
    target: &HermesTarget,
    catalog: &Catalog,
    ledger: &Ledger,
    want: Want,
    force: bool,
) -> SyncPlan {
    let placements = [Placement {
        name: WELLS_SKILL_NAME.to_owned(),
        scope: Scope::Builtin,
        target: Some(TargetId::Hermes),
        root: target.skills_dir.clone(),
        want,
    }];
    let snapshots = snapshot_placements(&placements);
    plan_sync(&placements, catalog, &snapshots, ledger, force)
}

fn install_plan(
    env: &SkillsEnv,
    target: &HermesTarget,
    catalog: &Catalog,
    ledger: &Ledger,
    force: bool,
) -> Result<SyncPlan, String> {
    refuse_shared_folder(env, target)?;
    let clash = find_name_clash(&target.skills_dir, WELLS_SKILL_NAME)?;
    let plan = raw_plan(target, catalog, ledger, Want::Install(0), force);
    let items = plan
        .items
        .into_iter()
        .map(|item| guarded(item, clash.as_deref()))
        .collect();
    Ok(SyncPlan { items, force })
}

fn guarded(item: PlanItem, clash: Option<&str>) -> PlanItem {
    if item.legacy {
        return PlanItem {
            action: Action::Unmanaged,
            reason: Some("exists and was not created by Wells; left untouched".to_owned()),
            legacy: false,
            ..item
        };
    }
    match clash {
        Some(reason) if item.action != Action::Unmanaged => PlanItem {
            action: Action::Blocked,
            reason: Some(reason.to_owned()),
            delete: Vec::new(),
            force: false,
            ..item
        },
        _ => item,
    }
}

fn uninstall_plan(target: &HermesTarget, catalog: &Catalog, ledger: &Ledger) -> SyncPlan {
    if target.skill_dir().symlink_metadata().is_err() {
        return SyncPlan::default();
    }
    let plan = raw_plan(target, catalog, ledger, Want::Remove, false);
    let items = plan
        .items
        .into_iter()
        .map(|item| match item.action {
            Action::Remove => PlanItem {
                reason: None,
                ..item
            },
            _ => item,
        })
        .collect();
    SyncPlan {
        items,
        force: false,
    }
}

fn leftover_warning(plan: &SyncPlan) -> Option<String> {
    plan.items
        .iter()
        .find(|item| item.action == Action::Remove && item.dir.exists())
        .map(|item| {
            format!(
                "{} still holds files Wells did not write; they were left in place",
                item.dir.display()
            )
        })
}

fn refuse_shared_folder(env: &SkillsEnv, target: &HermesTarget) -> Result<(), String> {
    let shared = TargetId::ALL
        .into_iter()
        .map(|t| env.global_root(t))
        .chain([env.personal_dir.clone()])
        .filter_map(|path| path.canonicalize().ok())
        .any(|path| path == target.skills_dir);
    if shared {
        return Err(format!(
            "{} already belongs to another agent or to your personal skills; check --hermes-root",
            target.skills_dir.display()
        ));
    }
    Ok(())
}

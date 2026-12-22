use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::apply::{ApplyContext, ApplyReport, apply_sync};
use super::catalog::{Catalog, scan_catalog};
use super::config::{SkillsConfig, load_config};
use super::ledger::{Ledger, load_ledger};
use super::placement::{PlacementFilter, PlacementInput, build_placements};
use super::plan::{SyncPlan, plan_sync};
use super::snapshot::snapshot_placements;
use super::trust::TrustStore;
use super::{Scope, SkillsEnv, now_ms};

#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: SkillsConfig,
    pub config_warning: Option<String>,
    pub ledger: Ledger,
    pub trust: TrustStore,
    pub catalog: Catalog,
}

pub fn load_state(env: &SkillsEnv, project_root: Option<&Path>) -> Result<Loaded, String> {
    let (config, config_warning) = load_config(&env.config_path);
    Ok(Loaded {
        config,
        config_warning,
        ledger: load_ledger(&env.ledger_path())?,
        trust: TrustStore::load(&env.trust_path())?,
        catalog: scan_catalog(env, project_root),
    })
}

pub fn compute_plan(
    env: &SkillsEnv,
    loaded: &Loaded,
    filter: &PlacementFilter,
    force: bool,
) -> SyncPlan {
    let placements = build_placements(&PlacementInput {
        env,
        catalog: &loaded.catalog,
        config: &loaded.config,
        ledger: &loaded.ledger,
        trust: &loaded.trust,
        filter,
    });
    let snapshots = snapshot_placements(&placements);
    plan_sync(
        &placements,
        &loaded.catalog,
        &snapshots,
        &loaded.ledger,
        force,
    )
}

#[derive(Debug, Clone, Default)]
pub struct SyncRequest {
    pub project_root: Option<PathBuf>,
    pub filter: PlacementFilter,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct SyncOutcome {
    pub loaded: Loaded,
    pub plan: SyncPlan,
    pub report: Option<ApplyReport>,
}

pub fn run_sync(env: &SkillsEnv, request: &SyncRequest) -> Result<SyncOutcome, String> {
    let mut loaded = load_state(env, request.project_root.as_deref())?;
    let plan = compute_plan(env, &loaded, &request.filter, request.force);
    if request.dry_run {
        return Ok(SyncOutcome {
            loaded,
            plan,
            report: None,
        });
    }
    let mut ledger = loaded.ledger.clone();
    let ctx = ApplyContext {
        env,
        catalog: &loaded.catalog,
        now_ms: now_ms(),
    };
    let report = apply_sync(&plan, &ctx, &mut ledger);
    loaded.ledger = ledger;
    Ok(SyncOutcome {
        loaded,
        plan,
        report: Some(report),
    })
}

pub fn auto_sync_request(names: BTreeSet<String>) -> SyncRequest {
    SyncRequest {
        project_root: None,
        filter: PlacementFilter {
            targets: BTreeSet::new(),
            only: names,
            scopes: [Scope::Personal].into_iter().collect(),
        },
        force: false,
        dry_run: false,
    }
}

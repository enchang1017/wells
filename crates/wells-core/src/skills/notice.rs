use std::collections::BTreeSet;

use super::builtin::WELLS_SKILL_NAME;
use super::config::SkillsConfig;
use super::placement::PlacementFilter;
use super::plan::SyncPlan;
use super::run::{Loaded, compute_plan};
use super::status::{TargetStatus, status_for};
use super::{SkillsEnv, TargetId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WellsTargetState {
    pub target: TargetId,
    pub status: TargetStatus,
    pub installed_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillNotice {
    pub outdated: Vec<TargetId>,
    pub installed_version: Option<String>,
    pub current_version: String,
}

impl SkillNotice {
    pub fn text(&self) -> String {
        let names: Vec<&str> = self.outdated.iter().map(|t| t.label()).collect();
        let installed = match self.installed_version.as_deref() {
            None => String::new(),
            Some("legacy") => "installed by an older Wells, ".to_owned(),
            Some(v) => format!("installed {v}, "),
        };
        format!(
            "Wells skill is out of date for {} ({installed}current {}).",
            names.join(", "),
            self.current_version
        )
    }
}

pub fn skill_notice(
    statuses: &[WellsTargetState],
    dismissed_version: Option<&str>,
    current_version: &str,
) -> Option<SkillNotice> {
    if dismissed_version == Some(current_version) {
        return None;
    }
    let outdated: Vec<&WellsTargetState> = statuses
        .iter()
        .filter(|s| s.status == TargetStatus::Outdated)
        .collect();
    if outdated.is_empty() {
        return None;
    }
    let installed_version = outdated
        .iter()
        .filter_map(|s| s.installed_version.clone())
        .find(|v| v != "legacy")
        .or_else(|| outdated.iter().find_map(|s| s.installed_version.clone()));
    Some(SkillNotice {
        outdated: outdated.iter().map(|s| s.target).collect(),
        installed_version,
        current_version: current_version.to_owned(),
    })
}

pub fn wells_target_states(env: &SkillsEnv, loaded: &Loaded) -> Vec<WellsTargetState> {
    let filter = PlacementFilter {
        targets: BTreeSet::new(),
        only: [WELLS_SKILL_NAME.to_owned()].into_iter().collect(),
        scopes: BTreeSet::new(),
    };
    let plan = compute_plan(env, loaded, &filter, false);
    wells_states_in_plan(&plan, &loaded.config)
}

pub fn wells_states_in_plan(plan: &SyncPlan, config: &SkillsConfig) -> Vec<WellsTargetState> {
    TargetId::ALL
        .into_iter()
        .map(|target| {
            let item = plan
                .items
                .iter()
                .find(|i| i.name == WELLS_SKILL_NAME && i.target == Some(target));
            WellsTargetState {
                target,
                status: status_for(item, config.target_enabled(target)),
                installed_version: item.and_then(|i| i.from_version.clone()),
            }
        })
        .collect()
}

pub fn targets_with(states: &[WellsTargetState], status: TargetStatus) -> Vec<TargetId> {
    states
        .iter()
        .filter(|s| s.status == status)
        .map(|s| s.target)
        .collect()
}

pub fn outdated_targets(states: &[WellsTargetState]) -> Vec<TargetId> {
    targets_with(states, TargetStatus::Outdated)
}

pub fn outdated_hint(states: &[WellsTargetState]) -> Option<String> {
    let count = outdated_targets(states).len();
    let noun = if count == 1 { "folder" } else { "folders" };
    (count > 0).then(|| {
        format!(
            "Wells skill is out of date in {count} agent {noun}: run wells skill sync --only wells"
        )
    })
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::catalog::{Catalog, SkillSource};
use super::config::SkillsConfig;
use super::env::project_root_for;
use super::ledger::Ledger;
use super::trust::{TrustState, TrustStore};
use super::{Scope, SkillsEnv, TargetId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    Install(usize),
    Remove,
    Blocked(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub name: String,
    pub scope: Scope,
    pub target: Option<TargetId>,
    pub root: PathBuf,
    pub want: Want,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlacementFilter {
    pub targets: BTreeSet<TargetId>,
    pub only: BTreeSet<String>,
    pub scopes: BTreeSet<Scope>,
}

impl PlacementFilter {
    fn target(&self, target: TargetId) -> bool {
        self.targets.is_empty() || self.targets.contains(&target)
    }

    fn name(&self, name: &str) -> bool {
        self.only.is_empty() || self.only.contains(name)
    }

    fn scope(&self, scope: Scope) -> bool {
        self.scopes.is_empty() || self.scopes.contains(&scope)
    }
}

pub struct PlacementInput<'a> {
    pub env: &'a SkillsEnv,
    pub catalog: &'a Catalog,
    pub config: &'a SkillsConfig,
    pub ledger: &'a Ledger,
    pub trust: &'a TrustStore,
    pub filter: &'a PlacementFilter,
}

pub fn build_placements(input: &PlacementInput<'_>) -> Vec<Placement> {
    let roots = considered_roots(input);
    let mut out = Vec::new();
    let mut keep_names: BTreeSet<(Scope, String)> = BTreeSet::new();
    for (index, source) in input.catalog.skills.iter().enumerate() {
        if !input.filter.name(&source.name) || !input.filter.scope(source.scope) {
            continue;
        }
        if !source.is_valid() {
            keep_names.insert((source.scope, source.name.clone()));
            continue;
        }
        if !input.config.is_enabled(&source.name) {
            continue;
        }
        if let Some(reason) = blocked_reason(input, source) {
            keep_names.insert((source.scope, source.name.clone()));
            out.push(blocked(source, input.catalog, reason));
            continue;
        }
        out.extend(installs(index, source, &roots));
    }
    out.extend(removals(input, &roots, &out, &keep_names));
    out
}

fn considered_roots(input: &PlacementInput<'_>) -> BTreeMap<PathBuf, (TargetId, Scope)> {
    let mut roots = BTreeMap::new();
    let enabled = TargetId::ALL
        .into_iter()
        .filter(|t| input.config.target_enabled(*t) && input.filter.target(*t));
    for target in enabled {
        roots.insert(input.env.global_root(target), (target, Scope::Personal));
        if let Some(repo) = &input.catalog.project_root
            && let Some(root) = project_root_for(repo, target)
        {
            roots.insert(root, (target, Scope::Project));
        }
    }
    roots
}

fn blocked_reason(input: &PlacementInput<'_>, source: &SkillSource) -> Option<String> {
    if source.scope != Scope::Project {
        return None;
    }
    let repo = input.catalog.project_root.as_deref()?;
    let state = input.trust.state(repo, &source.name, &source.tree_sha256);
    let prefix = &source.tree_sha256[..source.tree_sha256.len().min(8)];
    let lead = match state {
        TrustState::Trusted => return None,
        TrustState::Untrusted => "not trusted",
        TrustState::Changed => "changed since you trusted it",
    };
    Some(format!(
        "{lead}: wells skill show {name}, then wells skill trust {name} --sha {prefix}",
        name = source.name
    ))
}

fn blocked(source: &SkillSource, catalog: &Catalog, reason: String) -> Placement {
    Placement {
        name: source.name.clone(),
        scope: source.scope,
        target: None,
        root: catalog.project_root.clone().unwrap_or_default(),
        want: Want::Blocked(reason),
    }
}

fn installs(
    index: usize,
    source: &SkillSource,
    roots: &BTreeMap<PathBuf, (TargetId, Scope)>,
) -> Vec<Placement> {
    let wanted_scope = if source.scope == Scope::Project {
        Scope::Project
    } else {
        Scope::Personal
    };
    roots
        .iter()
        .filter(|(_, (_, scope))| *scope == wanted_scope)
        .map(|(root, (target, _))| Placement {
            name: source.name.clone(),
            scope: source.scope,
            target: Some(*target),
            root: root.clone(),
            want: Want::Install(index),
        })
        .collect()
}

fn removals(
    input: &PlacementInput<'_>,
    roots: &BTreeMap<PathBuf, (TargetId, Scope)>,
    desired: &[Placement],
    keep_names: &BTreeSet<(Scope, String)>,
) -> Vec<Placement> {
    let wanted: BTreeSet<(&PathBuf, &str)> =
        desired.iter().map(|p| (&p.root, p.name.as_str())).collect();
    input
        .ledger
        .entries
        .iter()
        .filter(|e| input.filter.name(&e.name) && input.filter.scope(e.scope))
        .filter(|e| !wanted.contains(&(&e.target_root, e.name.as_str())))
        .filter(|e| !keep_names.contains(&(e.scope, e.name.clone())))
        .filter_map(|e| {
            let (target, _) = roots.get(&e.target_root)?;
            Some(Placement {
                name: e.name.clone(),
                scope: e.scope,
                target: Some(*target),
                root: e.target_root.clone(),
                want: Want::Remove,
            })
        })
        .collect()
}

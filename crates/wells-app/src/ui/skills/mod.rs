mod actions;
mod auto;
mod jobs;
#[cfg(test)]
mod tests;
mod upgrade;
mod view;
mod view_detail;

use std::collections::BTreeMap;
use std::path::PathBuf;

use wells_core::skills::{
    AutoSyncDebouncer, Loaded, NotifyDedupe, Scope, SkillKind, SkillSource, SkillsEnv, SyncPlan,
    TargetId, TrustState,
};

pub(super) use actions::is_skills_action;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SkillsFilter {
    #[default]
    All,
    Builtin,
    Personal,
    Project,
    Workflows,
}

impl SkillsFilter {
    pub(super) const ALL: [Self; 5] = [
        Self::All,
        Self::Builtin,
        Self::Personal,
        Self::Project,
        Self::Workflows,
    ];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Builtin => "builtin",
            Self::Personal => "personal",
            Self::Project => "project",
            Self::Workflows => "workflows",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Builtin => "Built-in",
            Self::Personal => "Personal",
            Self::Project => "Project",
            Self::Workflows => "Workflows",
        }
    }

    fn accepts(self, source: &SkillSource) -> bool {
        match self {
            Self::All => true,
            Self::Builtin => source.scope == Scope::Builtin,
            Self::Personal => source.scope == Scope::Personal,
            Self::Project => source.scope == Scope::Project,
            Self::Workflows => source.kind == SkillKind::Workflow,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SkillsSnapshot {
    pub(super) loaded: Loaded,
    pub(super) plan: SyncPlan,
    pub(super) target_exists: BTreeMap<TargetId, bool>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct AutoSyncUi {
    pub(super) debouncer: AutoSyncDebouncer,
    pub(super) dedupe: NotifyDedupe,
    pub(super) running: bool,
    pub(super) last_sync_ms: Option<u64>,
    pub(super) last_skipped: usize,
    pub(super) poller: bool,
}

#[derive(Default)]
pub(super) struct SkillsUi {
    pub(super) env: Option<SkillsEnv>,
    pub(super) generation: u64,
    pub(super) loading: bool,
    pub(super) snapshot: Option<SkillsSnapshot>,
    pub(super) error: Option<String>,
    pub(super) filter: SkillsFilter,
    pub(super) selected: Option<(Scope, String)>,
    pub(super) preview: Option<SyncPlan>,
    pub(super) confirm_remove: bool,
    pub(super) confirm_replace: bool,
    pub(super) trust_review: bool,
    pub(super) busy: bool,
    pub(super) notice: Option<String>,
    pub(super) auto: AutoSyncUi,
    pub(super) opened: Vec<Vec<String>>,
}

impl SkillsUi {
    pub(super) fn rows(&self) -> Vec<&SkillSource> {
        self.snapshot.as_ref().map_or_else(Vec::new, |snap| {
            snap.loaded
                .catalog
                .skills
                .iter()
                .filter(|s| self.filter.accepts(s))
                .collect()
        })
    }

    pub(super) fn selected_source(&self) -> Option<&SkillSource> {
        let (scope, name) = self.selected.as_ref()?;
        self.snapshot
            .as_ref()?
            .loaded
            .catalog
            .find(name, Some(*scope))
    }

    pub(super) fn trust_state(&self, source: &SkillSource) -> Option<TrustState> {
        let snap = self.snapshot.as_ref()?;
        let repo = snap.loaded.catalog.project_root.as_deref()?;
        (source.scope == Scope::Project).then(|| {
            snap.loaded
                .trust
                .state(repo, &source.name, &source.tree_sha256)
        })
    }

    pub(super) fn auto_sync_on(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snap| snap.loaded.config.auto_sync_personal)
    }

    pub(super) fn project_root(&self) -> Option<PathBuf> {
        self.snapshot.as_ref()?.loaded.catalog.project_root.clone()
    }
}

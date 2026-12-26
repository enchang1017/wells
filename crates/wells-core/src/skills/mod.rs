mod apply;
mod auto;
pub mod builtin;
mod catalog;
mod config;
mod env;
mod frontmatter;
mod fsio;
mod hermes;
mod hermes_scan;
mod ledger;
mod marker;
mod notice;
mod placement;
mod plan;
mod project;
mod run;
mod snapshot;
mod status;
mod tree;
mod trust;
pub mod workflow;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests_apply;
#[cfg(test)]
mod tests_catalog;
#[cfg(test)]
mod tests_hermes;
#[cfg(test)]
mod tests_plan;
#[cfg(test)]
mod tests_wells_skill;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use apply::{
    ApplyContext, ApplyOutcome, ApplyReport, ApplyResult, apply_sync, copy_skill_folder,
};
pub use auto::{AUTO_SYNC_DEBOUNCE_MS, AutoSyncDebouncer, NotifyDedupe, personal_fingerprints};
pub use builtin::{
    EMBEDDED_SKILL_MD, LEGACY_WELLS_SKILL_SHA256, WELLS_SKILL_FILES, WELLS_SKILL_NAME,
    wells_skill_text,
};
pub use catalog::{
    Catalog, SkillKind, SkillSource, WORKFLOW_FILE, project_skills_dir, scan_catalog,
    scan_dir_source,
};
pub use config::{SkillsConfig, load_config, save_config};
pub use env::{ENV_WELLS_SKILLS_DIR, SkillsEnv, project_root_for};
pub use frontmatter::{Frontmatter, parse_frontmatter};
pub use hermes::{
    DEFAULT_HERMES_PROFILE, ENV_WELLS_HERMES_ROOT, HermesOutcome, HermesTarget,
    default_hermes_root, plan_hermes_sync, resolve_hermes_profile, run_hermes_sync,
    run_hermes_uninstall,
};
pub use ledger::{Ledger, LedgerEntry, load_ledger, save_ledger};
pub use marker::{MARKER_FILE, Marker};
pub use notice::{
    SkillNotice, WellsTargetState, outdated_hint, outdated_targets, skill_notice, targets_with,
    wells_states_in_plan, wells_target_states,
};
pub use placement::{Placement, PlacementFilter, PlacementInput, Want, build_placements};
pub use plan::{Action, PlanItem, SyncPlan, plan_sync};
pub use project::{append_exclude_lines, git_exclude_path, resolve_project_root};
pub use run::{
    Loaded, SyncOutcome, SyncRequest, auto_sync_request, compute_plan, load_state, run_sync,
};
pub use snapshot::{TargetDirState, read_target_dir, snapshot_placements};
pub use status::{TargetStatus, status_for};
pub use tree::{
    MAX_DEPTH, MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, TreeEntry, safe_relative, tree_sha256,
    walk_tree,
};
pub use trust::{MIN_SHA_PREFIX, TrustRecord, TrustState, TrustStore, check_sha_prefix};

pub const NAME_MAX_LEN: usize = 64;
pub const DESCRIPTION_MAX_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Builtin,
    Personal,
    Project,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Personal => "personal",
            Self::Project => "project",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Builtin => "built-in",
            Self::Personal => "personal",
            Self::Project => "project",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetId {
    Agents,
    Claude,
    Codex,
    Agy,
    Hermes,
}

impl TargetId {
    pub const ALL: [Self; 4] = [Self::Agents, Self::Claude, Self::Codex, Self::Agy];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Hermes => "hermes",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Shared",
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Agy => "Antigravity",
            Self::Hermes => "Hermes",
        }
    }

    pub const fn global_rel(self) -> &'static str {
        match self {
            Self::Agents => ".agents/skills",
            Self::Claude => ".claude/skills",
            Self::Codex => ".codex/skills",
            Self::Agy => ".gemini/antigravity/skills",
            Self::Hermes => ".hermes/skills",
        }
    }

    pub const fn project_rel(self) -> Option<&'static str> {
        match self {
            Self::Agents => Some(".agents/skills"),
            Self::Claude => Some(".claude/skills"),
            Self::Codex => None,
            Self::Agy => None,
            Self::Hermes => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == raw)
    }
}

impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn validate_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    let first_ok = bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !first_ok || !rest_ok || bytes.len() > NAME_MAX_LEN {
        return Err(format!(
            "`{name}` is not a valid skill name: use 1-{NAME_MAX_LEN} lowercase letters, digits or hyphens, starting with a letter or digit"
        ));
    }
    Ok(())
}

pub fn is_reserved_name(name: &str) -> bool {
    name == WELLS_SKILL_NAME || name.starts_with("wells-")
}

pub fn validate_custom_name(name: &str) -> Result<(), String> {
    validate_name(name)?;
    if is_reserved_name(name) {
        return Err(format!(
            "`{name}` is reserved for skills built into Wells (`wells` and `wells-*`); rename the folder, e.g. `my-{}`",
            name.trim_start_matches("wells-")
        ));
    }
    Ok(())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

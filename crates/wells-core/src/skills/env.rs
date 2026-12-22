use std::path::{Path, PathBuf};

use super::TargetId;
use crate::jira::ENV_WELLS_CONFIG_DIR;

pub const ENV_WELLS_SKILLS_DIR: &str = "WELLS_SKILLS_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsEnv {
    pub home: PathBuf,
    pub personal_dir: PathBuf,
    pub config_path: PathBuf,
    pub state_dir: PathBuf,
}

impl SkillsEnv {
    pub fn from_lookup<F>(wells_state_dir: &Path, lookup: F) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| {
            lookup(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = get("HOME").ok_or("cannot find skill folders: HOME is not set")?;
        let config_dir = get(ENV_WELLS_CONFIG_DIR).unwrap_or_else(|| home.join(".config/wells"));
        let personal_dir = get(ENV_WELLS_SKILLS_DIR).unwrap_or_else(|| config_dir.join("skills"));
        Ok(Self {
            home,
            personal_dir,
            config_path: config_dir.join("skills.json"),
            state_dir: wells_state_dir.join("skills"),
        })
    }

    pub fn from_process(wells_state_dir: &Path) -> Result<Self, String> {
        Self::from_lookup(wells_state_dir, |key| std::env::var(key).ok())
    }

    pub fn global_root(&self, target: TargetId) -> PathBuf {
        self.home.join(target.global_rel())
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.state_dir.join("ledger.json")
    }

    pub fn trust_path(&self) -> PathBuf {
        self.state_dir.join("trust.json")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.state_dir.join("backups")
    }
}

pub fn project_root_for(repo: &Path, target: TargetId) -> Option<PathBuf> {
    target.project_rel().map(|rel| repo.join(rel))
}

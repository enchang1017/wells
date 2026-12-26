use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wells_core::skills::{Loaded, SkillsEnv, TargetId, load_state, resolve_project_root};
use wells_core::{ENV_WELLS_STATE_DIR, current_uid};

use super::SkillTarget;

pub struct Ctx {
    pub env: SkillsEnv,
    pub project_root: Option<PathBuf>,
}

impl Ctx {
    pub fn resolve(cwd: Option<&Path>) -> Result<Self, String> {
        let state_dir = state_dir();
        let env = SkillsEnv::from_process(&state_dir)?;
        let dir = match cwd {
            Some(dir) => dir.to_path_buf(),
            None => std::env::current_dir().map_err(|err| format!("cannot read cwd: {err}"))?,
        };
        if !dir.is_dir() {
            return Err(format!("{} is not a folder", dir.display()));
        }
        Ok(Self {
            env,
            project_root: Some(resolve_project_root(&dir)),
        })
    }

    pub fn resolve_global() -> Result<Self, String> {
        Ok(Self {
            env: SkillsEnv::from_process(&state_dir())?,
            project_root: None,
        })
    }

    pub fn load(&self) -> Result<Loaded, String> {
        let loaded = load_state(&self.env, self.project_root.as_deref())?;
        if let Some(warning) = &loaded.config_warning {
            eprintln!("warning: {warning}");
        }
        for warning in &loaded.catalog.warnings {
            eprintln!("warning: {warning}");
        }
        Ok(loaded)
    }

    pub fn short(&self, path: &Path) -> String {
        match path.strip_prefix(&self.env.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}

pub fn targets(target: SkillTarget) -> BTreeSet<TargetId> {
    match target {
        SkillTarget::All => TargetId::ALL.into_iter().collect(),
        SkillTarget::Agents => [TargetId::Agents].into_iter().collect(),
        SkillTarget::Claude => [TargetId::Claude].into_iter().collect(),
        SkillTarget::Codex => [TargetId::Codex].into_iter().collect(),
        SkillTarget::Agy => [TargetId::Agy].into_iter().collect(),
        SkillTarget::Hermes => [TargetId::Hermes].into_iter().collect(),
    }
}

fn state_dir() -> PathBuf {
    let get = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    if let Some(dir) = get(ENV_WELLS_STATE_DIR) {
        return PathBuf::from(dir.trim());
    }
    match get("HOME") {
        Some(home) => PathBuf::from(home).join("Library/Application Support/wells"),
        None => PathBuf::from(format!("/tmp/wells-{}/state", current_uid())),
    }
}

use std::path::{Path, PathBuf};

pub const ENV_WELLS_EXTENSIONS_DIR: &str = "WELLS_EXTENSIONS_DIR";

const STATE_SUBDIR: &str = "extensions";
const APPROVALS_FILE: &str = "approvals.json";

#[must_use]
pub fn resolve_extensions_dir() -> Option<PathBuf> {
    resolve_extensions_dir_with_env(|key| std::env::var(key).ok())
}

#[must_use]
pub fn resolve_extensions_dir_with_env(
    get_env: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    if let Some(explicit) = get_env(ENV_WELLS_EXTENSIONS_DIR) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = get_env("HOME")?;
    let home = home.trim();
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("wells")
            .join("extensions"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionPaths {
    pub extensions_dir: Option<PathBuf>,
    pub state_root: PathBuf,
}

impl ExtensionPaths {
    #[must_use]
    pub fn new(extensions_dir: Option<PathBuf>, wells_state_dir: &Path) -> Self {
        Self {
            extensions_dir,
            state_root: wells_state_dir.join(STATE_SUBDIR),
        }
    }

    #[must_use]
    pub fn approvals_file(&self) -> PathBuf {
        self.state_root.join(APPROVALS_FILE)
    }

    #[must_use]
    pub fn extension_state(&self, name: &str) -> PathBuf {
        self.state_root.join(name)
    }

    #[must_use]
    pub fn data_dir(&self, name: &str) -> PathBuf {
        self.extension_state(name).join("data")
    }

    #[must_use]
    pub fn snapshot_dir(&self, name: &str) -> PathBuf {
        self.extension_state(name).join("run")
    }

    #[must_use]
    pub fn log_file(&self, name: &str) -> PathBuf {
        self.extension_state(name).join("extension.log")
    }

    #[must_use]
    pub fn status_file(&self, name: &str) -> PathBuf {
        self.extension_state(name).join("status.json")
    }

    #[must_use]
    pub fn source_dir(&self, name: &str) -> Option<PathBuf> {
        self.extensions_dir.as_ref().map(|dir| dir.join(name))
    }
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::jira::ENV_WELLS_CONFIG_DIR;
use crate::templates::ENV_WELLS_TEMPLATES_DIR;

pub const ENV_WELLS_HERDR_CORE_DIR: &str = "WELLS_HERDR_CORE_DIR";
pub const ENV_WELLS_HERDR_APP_DIR: &str = "WELLS_HERDR_APP_DIR";
pub const ENV_HERDR_APP_HOME: &str = "HERDR_APP_HOME";
pub const ENV_WELLS_HERDR_SPACES_JSON: &str = "WELLS_HERDR_SPACES_JSON";

const ENV_WELLS_PREFERENCES_PATH: &str = "WELLS_PREFERENCES_PATH";
const ENV_WELLS_KEYMAP_PATH: &str = "WELLS_KEYMAP_PATH";
const SPACES_SNAPSHOT_FILE: &str = "herdr-spaces.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrSources {
    pub core_dir: PathBuf,
    pub app_dir: PathBuf,
    pub spaces_file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WellsTargets {
    pub templates_dir: PathBuf,
    pub preferences_path: PathBuf,
    pub keymap_path: PathBuf,
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrateEnv {
    pub herdr: HerdrSources,
    pub wells: WellsTargets,
    pub home: PathBuf,
}

impl MigrateEnv {
    pub fn from_process(state_dir: PathBuf, spaces_from: Option<PathBuf>) -> Result<Self, String> {
        Self::from_lookup(state_dir, spaces_from, |key| std::env::var(key).ok())
    }

    pub fn from_lookup<F>(
        state_dir: PathBuf,
        spaces_from: Option<PathBuf>,
        get_env: F,
    ) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let env_path = |key: &str| {
            get_env(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let home = env_path("HOME").ok_or_else(|| "HOME is not set".to_owned())?;
        let dot_config = home.join(".config");
        let config_dir = env_path(ENV_WELLS_CONFIG_DIR).unwrap_or_else(|| dot_config.join("wells"));
        let app_dir = env_path(ENV_WELLS_HERDR_APP_DIR)
            .or_else(|| env_path(ENV_HERDR_APP_HOME))
            .unwrap_or_else(|| dot_config.join("herdr-app"));
        let default_snapshot = config_dir.join(SPACES_SNAPSHOT_FILE);
        let spaces_file = spaces_from
            .or_else(|| env_path(ENV_WELLS_HERDR_SPACES_JSON))
            .or_else(|| default_snapshot.is_file().then_some(default_snapshot));
        Ok(Self {
            herdr: HerdrSources {
                core_dir: env_path(ENV_WELLS_HERDR_CORE_DIR)
                    .unwrap_or_else(|| dot_config.join("herdr-core")),
                app_dir,
                spaces_file,
            },
            wells: WellsTargets {
                templates_dir: env_path(ENV_WELLS_TEMPLATES_DIR)
                    .unwrap_or_else(|| dot_config.join("wells").join("templates")),
                preferences_path: env_path(ENV_WELLS_PREFERENCES_PATH)
                    .unwrap_or_else(|| dot_config.join("wells").join("preferences.json")),
                keymap_path: env_path(ENV_WELLS_KEYMAP_PATH)
                    .unwrap_or_else(|| dot_config.join("wells").join("keymap.json")),
                state_dir,
            },
            home,
        })
    }

    #[must_use]
    pub fn describe(&self) -> BTreeMap<String, String> {
        let show = |path: &Path| path.display().to_string();
        BTreeMap::from([
            ("herdr_core_dir".to_owned(), show(&self.herdr.core_dir)),
            ("herdr_app_dir".to_owned(), show(&self.herdr.app_dir)),
            (
                "herdr_spaces_file".to_owned(),
                self.herdr
                    .spaces_file
                    .as_deref()
                    .map_or_else(|| "(none)".to_owned(), show),
            ),
            (
                "wells_templates_dir".to_owned(),
                show(&self.wells.templates_dir),
            ),
            (
                "wells_preferences".to_owned(),
                show(&self.wells.preferences_path),
            ),
            ("wells_keymap".to_owned(), show(&self.wells.keymap_path)),
            ("wells_state_dir".to_owned(), show(&self.wells.state_dir)),
        ])
    }

    #[must_use]
    pub fn expand_folder(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "~" {
            return self.home.display().to_string();
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return self.home.join(rest).display().to_string();
        }
        trimmed.to_owned()
    }
}

pub(super) fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("{} is not UTF-8", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

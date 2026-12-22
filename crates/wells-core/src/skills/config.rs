use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::TargetId;
use super::fsio::write_atomic;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsConfig {
    #[serde(default = "schema_one")]
    pub schema: u32,
    #[serde(default = "all_targets")]
    pub targets: BTreeSet<TargetId>,
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    #[serde(default)]
    pub auto_sync_personal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_notice_dismissed_version: Option<String>,
}

const fn schema_one() -> u32 {
    1
}

fn all_targets() -> BTreeSet<TargetId> {
    TargetId::ALL.into_iter().collect()
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            schema: 1,
            targets: all_targets(),
            disabled: BTreeSet::new(),
            auto_sync_personal: false,
            skills_notice_dismissed_version: None,
        }
    }
}

impl SkillsConfig {
    pub fn target_enabled(&self, target: TargetId) -> bool {
        self.targets.contains(&target)
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        !self.disabled.contains(name)
    }

    pub fn with_enabled(&self, name: &str, enabled: bool) -> Self {
        let mut next = self.clone();
        if enabled {
            next.disabled.remove(name);
        } else {
            next.disabled.insert(name.to_owned());
        }
        next
    }

    pub fn with_target(&self, target: TargetId, enabled: bool) -> Self {
        let mut next = self.clone();
        if enabled {
            next.targets.insert(target);
        } else {
            next.targets.remove(&target);
        }
        next
    }

    pub fn with_notice_dismissed(&self, version: &str) -> Self {
        Self {
            skills_notice_dismissed_version: Some(version.to_owned()),
            ..self.clone()
        }
    }

    pub fn with_auto_sync(&self, on: bool) -> Self {
        Self {
            auto_sync_personal: on,
            ..self.clone()
        }
    }
}

pub fn load_config(path: &Path) -> (SkillsConfig, Option<String>) {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<SkillsConfig>(&bytes) {
            Ok(config) => (config, None),
            Err(err) => (
                SkillsConfig::default(),
                Some(format!(
                    "{} is not valid ({err}); using defaults until you change a skill setting",
                    path.display()
                )),
            ),
        },
        Err(err) if err.kind() == ErrorKind::NotFound => (SkillsConfig::default(), None),
        Err(err) => (
            SkillsConfig::default(),
            Some(format!("cannot read {}: {err}", path.display())),
        ),
    }
}

pub fn save_config(path: &Path, config: &SkillsConfig) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(config).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    write_atomic(path, &bytes, false)
}

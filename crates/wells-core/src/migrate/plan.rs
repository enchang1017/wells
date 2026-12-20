use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::layout_port::LayoutView;
use super::paths::MigrateEnv;
use super::{app_settings, core_config, keys, spaces, template_map};

pub const LIVE_TERMINALS_NOTE: &str = "Live Herdr terminals (PTYs) are never migrated: their programs keep running in Herdr. Start new ones in Wells.";

const READ_ONLY_NOTE: &str =
    "Herdr files are only read; nothing under the Herdr directories is changed.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Spaces,
    Templates,
    Settings,
    Keys,
}

impl Group {
    pub const ALL: [Self; 4] = [Self::Spaces, Self::Templates, Self::Settings, Self::Keys];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Spaces => "spaces",
            Self::Templates => "templates",
            Self::Settings => "settings",
            Self::Keys => "keys",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spaces => "Spaces",
            Self::Templates => "Templates",
            Self::Settings => "Settings",
            Self::Keys => "Shortcuts",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let wanted = raw.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|group| group.id() == wanted)
            .ok_or_else(|| {
                format!("unknown group `{raw}` (use spaces, templates, settings or keys)")
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Import,
    AlreadyPresent,
    Conflict,
    Unsupported,
}

impl ItemStatus {
    pub const ALL: [Self; 4] = [
        Self::Import,
        Self::AlreadyPresent,
        Self::Conflict,
        Self::Unsupported,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::AlreadyPresent => "already present",
            Self::Conflict => "conflict",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonTarget {
    Preferences,
    Keymap,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    File {
        path: PathBuf,
        contents: String,
    },
    Json {
        target: JsonTarget,
        key: String,
        value: Value,
    },
    Space(Value),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanItem {
    pub group: Group,
    pub key: String,
    pub status: ItemStatus,
    pub reason: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub overwritable: bool,
    #[serde(skip)]
    pub change: Option<Change>,
}

impl PlanItem {
    pub(super) fn new(group: Group, key: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            group,
            key: key.into(),
            status: ItemStatus::Unsupported,
            reason: String::new(),
            source: source.into(),
            target: None,
            overwritable: false,
            change: None,
        }
    }

    pub(super) fn status(mut self, status: ItemStatus, reason: impl Into<String>) -> Self {
        self.status = status;
        self.reason = reason.into();
        self
    }

    pub(super) fn target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    pub(super) fn change(mut self, change: Change) -> Self {
        self.change = Some(change);
        self
    }

    pub(super) fn overwritable(mut self) -> Self {
        self.overwritable = true;
        self
    }

    #[must_use]
    pub fn will_apply(&self, groups: &BTreeSet<Group>, overwrite: bool) -> bool {
        groups.contains(&self.group)
            && self.change.is_some()
            && match self.status {
                ItemStatus::Import => true,
                ItemStatus::Conflict => overwrite && self.overwritable,
                ItemStatus::AlreadyPresent | ItemStatus::Unsupported => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub notes: Vec<String>,
    pub sources: BTreeMap<String, String>,
    pub items: Vec<PlanItem>,
}

impl Plan {
    #[must_use]
    pub fn summary(&self) -> BTreeMap<ItemStatus, usize> {
        let mut counts: BTreeMap<ItemStatus, usize> =
            ItemStatus::ALL.into_iter().map(|s| (s, 0)).collect();
        for item in &self.items {
            *counts.entry(item.status).or_default() += 1;
        }
        counts
    }

    #[must_use]
    pub fn items_in(&self, group: Group) -> Vec<&PlanItem> {
        self.items
            .iter()
            .filter(|item| item.group == group)
            .collect()
    }

    #[must_use]
    pub fn applicable(&self, groups: &BTreeSet<Group>, overwrite: bool) -> usize {
        self.items
            .iter()
            .filter(|item| item.will_apply(groups, overwrite))
            .count()
    }
}

#[must_use]
pub fn build_plan(env: &MigrateEnv, layout: &LayoutView, seed: u64) -> Plan {
    let mut items = spaces::plan(env, layout, seed);
    items.extend(template_map::plan(env));
    items.extend(core_config::plan(env));
    items.extend(app_settings::plan(env));
    items.extend(keys::plan(env));
    Plan {
        notes: vec![LIVE_TERMINALS_NOTE.to_owned(), READ_ONLY_NOTE.to_owned()],
        sources: env.describe(),
        items,
    }
}

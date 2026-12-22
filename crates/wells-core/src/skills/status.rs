use serde::Serialize;

use super::Scope;
use super::plan::{Action, PlanItem};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetStatus {
    Synced,
    Outdated,
    OutOfSync,
    Edited,
    Conflict,
    Missing,
    Off,
    Untrusted,
    Inactive,
}

impl TargetStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Synced => "synced",
            Self::Outdated => "outdated",
            Self::OutOfSync => "out of sync",
            Self::Edited => "edited",
            Self::Conflict => "conflict",
            Self::Missing => "missing",
            Self::Off => "off",
            Self::Untrusted | Self::Inactive => "-",
        }
    }

    pub const fn legacy_status(self) -> &'static str {
        match self {
            Self::Synced => "up_to_date",
            Self::Outdated | Self::OutOfSync => "outdated",
            Self::Edited => "modified",
            Self::Conflict => "unmanaged",
            Self::Missing | Self::Untrusted | Self::Inactive => "missing",
            Self::Off => "off",
        }
    }

    pub const fn is_attention(self) -> bool {
        matches!(self, Self::Edited | Self::Conflict)
    }
}

pub fn status_for(item: Option<&PlanItem>, target_enabled: bool) -> TargetStatus {
    if !target_enabled {
        return TargetStatus::Off;
    }
    let Some(item) = item else {
        return TargetStatus::Inactive;
    };
    match item.action {
        Action::Create => TargetStatus::Missing,
        Action::Unchanged => TargetStatus::Synced,
        Action::Update if item.scope == Scope::Builtin || item.legacy => TargetStatus::Outdated,
        Action::Update => TargetStatus::OutOfSync,
        Action::Modified | Action::Keep => TargetStatus::Edited,
        Action::Unmanaged => TargetStatus::Conflict,
        Action::Blocked => TargetStatus::Untrusted,
        Action::Remove => TargetStatus::Inactive,
    }
}

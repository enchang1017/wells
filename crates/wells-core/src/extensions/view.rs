use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::approvals::{ApprovalFile, ApprovalState, evaluate_approval};
use super::catalog::DiscoveredExtension;
use super::manifest::Manifest;
use super::permissions::Permissions;
use super::supervisor::{Phase, RuntimeSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionStatus {
    Invalid,
    Unapproved,
    NeedsReapproval,
    Approved,
    Starting,
    Running,
    Backoff,
    Failed,
    Stopped,
}

impl ExtensionStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Unapproved => "not approved",
            Self::NeedsReapproval => "needs re-approval",
            Self::Approved => "approved",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Backoff => "restarting",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    #[must_use]
    pub fn is_approved(self) -> bool {
        !matches!(
            self,
            Self::Invalid | Self::Unapproved | Self::NeedsReapproval
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionView {
    pub name: String,
    pub dir: PathBuf,
    pub status: ExtensionStatus,
    pub detail: Option<String>,
    pub manifest: Option<Manifest>,
    pub hash: Option<String>,
    pub requested: Option<Permissions>,
    pub granted: Option<Permissions>,
    pub runtime: Option<RuntimeSnapshot>,
}

pub fn approval_for(
    entry: &DiscoveredExtension,
    approvals: &Result<ApprovalFile, String>,
) -> Result<ApprovalState, String> {
    let loaded = entry.load.as_ref().map_err(Clone::clone)?;
    let file = approvals.as_ref().map_err(Clone::clone)?;
    Ok(evaluate_approval(
        &loaded.manifest,
        &loaded.digest.hash,
        file.extensions.get(&entry.name),
    ))
}

#[must_use]
pub fn build_view(
    entry: &DiscoveredExtension,
    approvals: &Result<ApprovalFile, String>,
    runtime: Option<RuntimeSnapshot>,
) -> ExtensionView {
    let approval = approval_for(entry, approvals);
    let (status, detail) = derive_status(entry, &approval, runtime.as_ref());
    let granted = match &approval {
        Ok(state) => state.granted().cloned(),
        Err(_) => None,
    };
    ExtensionView {
        name: entry.name.clone(),
        dir: entry.dir.clone(),
        status,
        detail,
        manifest: entry.manifest().cloned(),
        hash: entry.hash().map(str::to_owned),
        requested: entry.manifest().map(|m| m.permissions.clone()),
        granted,
        runtime,
    }
}

#[must_use]
pub fn derive_status(
    entry: &DiscoveredExtension,
    approval: &Result<ApprovalState, String>,
    runtime: Option<&RuntimeSnapshot>,
) -> (ExtensionStatus, Option<String>) {
    if let Err(err) = &entry.load {
        return (ExtensionStatus::Invalid, Some(err.clone()));
    }
    match approval {
        Err(err) => (ExtensionStatus::Unapproved, Some(err.clone())),
        Ok(ApprovalState::Unapproved) => (ExtensionStatus::Unapproved, None),
        Ok(ApprovalState::NeedsReapproval(reason)) => {
            (ExtensionStatus::NeedsReapproval, Some(reason.clone()))
        }
        Ok(ApprovalState::Approved(_)) => match runtime {
            None => (ExtensionStatus::Approved, None),
            Some(runtime) => {
                let status = match runtime.phase {
                    Phase::Starting => ExtensionStatus::Starting,
                    Phase::Running => ExtensionStatus::Running,
                    Phase::Backoff => ExtensionStatus::Backoff,
                    Phase::Failed => ExtensionStatus::Failed,
                    Phase::Stopped => ExtensionStatus::Stopped,
                };
                (status, runtime.last_error.clone())
            }
        },
    }
}

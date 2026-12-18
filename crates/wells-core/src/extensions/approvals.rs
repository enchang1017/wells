use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::manifest::Manifest;
use super::permissions::{PermissionKind, Permissions};
use crate::statefile::{read_json, write_json_atomic};

pub const APPROVALS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRecord {
    pub hash: String,
    pub version: String,
    pub requested: Permissions,
    pub granted: Permissions,
    pub approved_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalFile {
    pub version: u32,
    #[serde(default)]
    pub extensions: BTreeMap<String, ApprovalRecord>,
}

impl Default for ApprovalFile {
    fn default() -> Self {
        Self {
            version: APPROVALS_VERSION,
            extensions: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalState {
    Approved(ApprovalRecord),
    Unapproved,
    NeedsReapproval(String),
}

impl ApprovalState {
    #[must_use]
    pub fn granted(&self) -> Option<&Permissions> {
        match self {
            Self::Approved(record) => Some(&record.granted),
            _ => None,
        }
    }
}

#[must_use]
pub fn evaluate_approval(
    manifest: &Manifest,
    hash: &str,
    record: Option<&ApprovalRecord>,
) -> ApprovalState {
    let Some(record) = record else {
        return ApprovalState::Unapproved;
    };
    if record.hash != hash {
        return ApprovalState::NeedsReapproval(format!(
            "code or manifest changed since approval (approved {}, now {})",
            short_hash(&record.hash),
            short_hash(hash)
        ));
    }
    if record.requested != manifest.permissions {
        return ApprovalState::NeedsReapproval(
            "requested permissions changed since approval".to_owned(),
        );
    }
    if !record.granted.is_within(&record.requested) {
        return ApprovalState::NeedsReapproval(
            "approval grants more than the extension requested; approve again".to_owned(),
        );
    }
    ApprovalState::Approved(record.clone())
}

#[must_use]
pub fn short_hash(hash: &str) -> String {
    let digest = hash.strip_prefix("sha256:").unwrap_or(hash);
    format!("sha256:{}", &digest[..digest.len().min(12)])
}

#[must_use]
pub fn new_record(
    manifest: &Manifest,
    hash: &str,
    withheld: &BTreeSet<PermissionKind>,
) -> ApprovalRecord {
    ApprovalRecord {
        hash: hash.to_owned(),
        version: manifest.version.clone(),
        requested: manifest.permissions.clone(),
        granted: manifest.permissions.without(withheld),
        approved_at_ms: now_ms(),
    }
}

#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalStore {
    path: PathBuf,
}

impl ApprovalStore {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<ApprovalFile, String> {
        let file: ApprovalFile = read_json(&self.path)
            .map_err(|err| {
                format!(
                    "approvals file is unreadable ({err}); every extension is treated as unapproved"
                )
            })?
            .unwrap_or_default();
        if file.version != APPROVALS_VERSION {
            return Err(format!(
                "approvals file version {} is not supported; every extension is treated as unapproved",
                file.version
            ));
        }
        Ok(file)
    }

    pub fn approve(&self, name: &str, record: ApprovalRecord) -> Result<(), String> {
        let mut file = self.load()?;
        file.extensions.insert(name.to_owned(), record);
        self.save(&file)
    }

    pub fn revoke(&self, name: &str) -> Result<bool, String> {
        let mut file = self.load()?;
        let removed = file.extensions.remove(name).is_some();
        if removed {
            self.save(&file)?;
        }
        Ok(removed)
    }

    fn save(&self, file: &ApprovalFile) -> Result<(), String> {
        write_json_atomic(&self.path, file)
            .map_err(|err| format!("cannot write {}: {err}", self.path.display()))
    }
}

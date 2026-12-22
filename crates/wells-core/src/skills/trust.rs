use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fsio::write_atomic;

pub const MIN_SHA_PREFIX: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub repo_root: PathBuf,
    pub name: String,
    pub tree_sha256: String,
    pub trusted_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustState {
    Trusted,
    Untrusted,
    Changed,
}

impl TrustState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "not trusted",
            Self::Changed => "changed since you trusted it",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    entries: Vec<TrustRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustStore {
    pub records: Vec<TrustRecord>,
}

impl TrustStore {
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<TrustFile>(&bytes)
                .map(|file| Self {
                    records: file.entries,
                })
                .map_err(|err| format!("{} is not valid: {err}", path.display())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("cannot read {}: {err}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let file = TrustFile {
            schema: 1,
            entries: self.records.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|err| err.to_string())?;
        bytes.push(b'\n');
        write_atomic(path, &bytes, false)
    }

    pub fn state(&self, repo_root: &Path, name: &str, tree_sha256: &str) -> TrustState {
        match self.find(repo_root, name) {
            Some(record) if record.tree_sha256 == tree_sha256 => TrustState::Trusted,
            Some(_) => TrustState::Changed,
            None => TrustState::Untrusted,
        }
    }

    fn find(&self, repo_root: &Path, name: &str) -> Option<&TrustRecord> {
        self.records
            .iter()
            .find(|r| r.repo_root == repo_root && r.name == name)
    }

    pub fn trusted(&self, record: TrustRecord) -> Self {
        let mut records: Vec<TrustRecord> = self
            .records
            .iter()
            .filter(|r| !(r.repo_root == record.repo_root && r.name == record.name))
            .cloned()
            .collect();
        records.push(record);
        Self { records }
    }

    pub fn untrusted(&self, repo_root: &Path, name: &str) -> Self {
        Self {
            records: self
                .records
                .iter()
                .filter(|r| !(r.repo_root == repo_root && r.name == name))
                .cloned()
                .collect(),
        }
    }
}

pub fn check_sha_prefix(prefix: &str, tree_sha256: &str) -> Result<(), String> {
    let prefix = prefix.trim().to_ascii_lowercase();
    if prefix.len() < MIN_SHA_PREFIX || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "--sha needs at least {MIN_SHA_PREFIX} hex characters of the tree sha256 shown by `wells skill show`"
        ));
    }
    if !tree_sha256.starts_with(&prefix) {
        return Err(format!(
            "--sha {prefix} does not match the current content (tree sha256 {}…); run `wells skill show` again and review it",
            &tree_sha256[..tree_sha256.len().min(12)]
        ));
    }
    Ok(())
}

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Scope;
use super::fsio::write_atomic;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub target_root: PathBuf,
    pub name: String,
    pub scope: Scope,
    pub version: String,
    #[serde(default)]
    pub tree_sha256: String,
    pub files: BTreeMap<String, String>,
    pub written_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub entries: Vec<LedgerEntry>,
}

impl Ledger {
    pub fn get(&self, root: &Path, name: &str) -> Option<&LedgerEntry> {
        self.entries
            .iter()
            .find(|entry| entry.target_root == root && entry.name == name)
    }

    pub fn upsert(&mut self, entry: LedgerEntry) {
        self.remove(&entry.target_root.clone(), &entry.name.clone());
        self.entries.push(entry);
        self.entries.sort_by(|a, b| {
            (a.target_root.as_path(), a.name.as_str()).cmp(&(b.target_root.as_path(), &b.name))
        });
    }

    pub fn remove(&mut self, root: &Path, name: &str) {
        self.entries
            .retain(|entry| !(entry.target_root == root && entry.name == name));
    }
}

pub fn load_ledger(path: &Path) -> Result<Ledger, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("{} is not valid: {err}", path.display())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Ledger {
            schema: 1,
            entries: Vec::new(),
        }),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

pub fn save_ledger(path: &Path, ledger: &Ledger) -> Result<(), String> {
    let stored = Ledger {
        schema: 1,
        entries: ledger.entries.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&stored).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    write_atomic(path, &bytes, false)
}

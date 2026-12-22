use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::Scope;

pub const MARKER_FILE: &str = ".wells-managed.json";
pub const MANAGED_BY: &str = "wells";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub managed_by: String,
    pub name: String,
    pub scope: Scope,
    pub source: String,
    pub version: String,
    pub tree_sha256: String,
}

impl Marker {
    pub fn is_for(&self, name: &str) -> bool {
        self.managed_by == MANAGED_BY && self.name == name
    }

    pub fn read(dir: &Path) -> Option<Self> {
        let bytes = fs::read(dir.join(MARKER_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }
}

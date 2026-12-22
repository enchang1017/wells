use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::marker::Marker;
use super::placement::Placement;
use super::tree::walk_target;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetDirState {
    pub exists: bool,
    pub marker: Option<Marker>,
    pub files: BTreeMap<String, String>,
    pub problem: Option<String>,
}

pub fn read_target_dir(dir: &Path) -> TargetDirState {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(_) => return TargetDirState::default(),
    };
    if !meta.is_dir() {
        return TargetDirState {
            exists: true,
            problem: Some("exists and is not a plain folder".to_owned()),
            ..TargetDirState::default()
        };
    }
    let marker = Marker::read(dir);
    match walk_target(dir) {
        Ok(entries) => TargetDirState {
            exists: true,
            marker,
            files: entries.into_iter().map(|e| (e.rel, e.sha256)).collect(),
            problem: None,
        },
        Err(err) => TargetDirState {
            exists: true,
            marker,
            files: BTreeMap::new(),
            problem: Some(err),
        },
    }
}

pub fn snapshot_placements(placements: &[Placement]) -> BTreeMap<PathBuf, TargetDirState> {
    let dirs: BTreeSet<PathBuf> = placements
        .iter()
        .filter(|p| p.target.is_some())
        .map(|p| p.root.join(&p.name))
        .collect();
    dirs.into_iter()
        .map(|dir| {
            let state = read_target_dir(&dir);
            (dir, state)
        })
        .collect()
}

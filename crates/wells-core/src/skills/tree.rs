use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};

use super::marker::MARKER_FILE;
use crate::osc_recovery::{Sha256Hasher, sha256_hex};

pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 5 * 1024 * 1024;
pub const MAX_FILES: usize = 200;
pub const MAX_DEPTH: usize = 4;

const FINDER_FILE: &str = ".DS_Store";
const SNAPSHOT_MAX_FILES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub rel: String,
    pub sha256: String,
    pub size: u64,
    pub executable: bool,
}

#[derive(Clone, Copy)]
struct Limits {
    enforce: bool,
}

struct Walk<'a> {
    root: &'a Path,
    limits: Limits,
    entries: Vec<TreeEntry>,
    total: u64,
}

pub fn walk_tree(root: &Path) -> Result<Vec<TreeEntry>, String> {
    walk_with(root, Limits { enforce: true })
}

pub(crate) fn walk_target(root: &Path) -> Result<Vec<TreeEntry>, String> {
    walk_with(root, Limits { enforce: false })
}

fn walk_with(root: &Path, limits: Limits) -> Result<Vec<TreeEntry>, String> {
    let mut walk = Walk {
        root,
        limits,
        entries: Vec::new(),
        total: 0,
    };
    walk.dir(root, 0)?;
    walk.entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(walk.entries)
}

impl Walk<'_> {
    fn dir(&mut self, dir: &Path, depth: usize) -> Result<(), String> {
        let reader =
            fs::read_dir(dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
        let mut children: Vec<_> = reader
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
        children.sort_by_key(fs::DirEntry::file_name);
        for child in children {
            let name = child.file_name().to_string_lossy().into_owned();
            if name == FINDER_FILE || (depth == 0 && name == MARKER_FILE) {
                continue;
            }
            self.entry(&child.path(), depth)?;
        }
        Ok(())
    }

    fn entry(&mut self, path: &Path, depth: usize) -> Result<(), String> {
        let rel = self.rel(path);
        let meta =
            fs::symlink_metadata(path).map_err(|err| format!("cannot inspect {rel}: {err}"))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            if self.limits.enforce && depth + 1 > MAX_DEPTH {
                return Err(format!(
                    "{rel} is nested more than {MAX_DEPTH} folders deep"
                ));
            }
            return self.dir(path, depth + 1);
        }
        if !kind.is_file() {
            return Err(format!(
                "{rel} is a symlink or special file; skills may only contain regular files"
            ));
        }
        self.file(path, rel, &meta)
    }

    fn file(&mut self, path: &Path, rel: String, meta: &fs::Metadata) -> Result<(), String> {
        if rel.chars().any(char::is_control) {
            return Err(format!("file name {rel:?} contains control characters"));
        }
        let size = meta.len();
        self.total += size;
        self.check_limits(&rel, size)?;
        let bytes = fs::read(path).map_err(|err| format!("cannot read {rel}: {err}"))?;
        self.entries.push(TreeEntry {
            rel,
            sha256: sha256_hex(&bytes),
            size,
            executable: meta.permissions().mode() & 0o111 != 0,
        });
        Ok(())
    }

    fn check_limits(&self, rel: &str, size: u64) -> Result<(), String> {
        let count = self.entries.len() + 1;
        if !self.limits.enforce {
            return if count > SNAPSHOT_MAX_FILES {
                Err(format!("more than {SNAPSHOT_MAX_FILES} files"))
            } else {
                Ok(())
            };
        }
        if size > MAX_FILE_BYTES {
            return Err(format!("{rel} is larger than 1 MiB"));
        }
        if self.total > MAX_TOTAL_BYTES {
            return Err("the skill folder is larger than 5 MiB".to_owned());
        }
        if count > MAX_FILES {
            return Err(format!("the skill folder has more than {MAX_FILES} files"));
        }
        Ok(())
    }

    fn rel(&self, path: &Path) -> String {
        path.strip_prefix(self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }
}

pub fn tree_sha256(entries: &[TreeEntry]) -> String {
    let mut sorted: Vec<&TreeEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.rel.cmp(&b.rel));
    let mut hasher = Sha256Hasher::new();
    for entry in sorted {
        hasher.update(entry.rel.as_bytes());
        hasher.update(&[0]);
        hasher.update(if entry.executable { b"x" } else { b"-" });
        hasher.update(&[0]);
        hasher.update(entry.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize_hex()
}

pub fn safe_relative(rel: &str) -> Result<(), String> {
    let path = Path::new(rel);
    let normal = !rel.is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !normal {
        return Err(format!(
            "refusing path {rel:?}: it must stay inside the skill folder"
        ));
    }
    Ok(())
}

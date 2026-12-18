use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::manifest::{MANIFEST_FILE, MAX_MANIFEST_BYTES, Manifest, parse_manifest, validate_name};
use super::tree::{TreeDigest, digest_tree, fingerprint_tree};

pub const MAX_EXTENSIONS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedExtension {
    pub manifest: Manifest,
    pub digest: TreeDigest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredExtension {
    pub name: String,
    pub dir: PathBuf,
    pub fingerprint: Option<String>,
    pub load: Result<LoadedExtension, String>,
}

impl DiscoveredExtension {
    #[must_use]
    pub fn manifest(&self) -> Option<&Manifest> {
        self.load.as_ref().ok().map(|loaded| &loaded.manifest)
    }

    #[must_use]
    pub fn hash(&self) -> Option<&str> {
        self.load
            .as_ref()
            .ok()
            .map(|loaded| loaded.digest.hash.as_str())
    }
}

pub fn load_extension(dir: &Path, name: &str) -> Result<LoadedExtension, String> {
    validate_name(name).map_err(|err| format!("folder {err}"))?;
    let manifest_path = dir.join(MANIFEST_FILE);
    let meta = fs::symlink_metadata(&manifest_path)
        .map_err(|err| format!("{MANIFEST_FILE} is missing or unreadable: {err}"))?;
    if !meta.is_file() {
        return Err(format!("{MANIFEST_FILE} must be a regular file"));
    }
    if meta.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(format!(
            "{MANIFEST_FILE} is larger than {} KiB",
            MAX_MANIFEST_BYTES / 1024
        ));
    }
    let bytes =
        fs::read(&manifest_path).map_err(|err| format!("cannot read {MANIFEST_FILE}: {err}"))?;
    let manifest = parse_manifest(&bytes)?;
    if manifest.name != name {
        return Err(format!(
            "manifest name `{}` must match its folder name `{name}`",
            manifest.name
        ));
    }
    let entry = dir.join(&manifest.entry.path);
    let entry_meta = fs::symlink_metadata(&entry)
        .map_err(|_| format!("entry `{}` does not exist", manifest.entry.path))?;
    if !entry_meta.is_file() {
        return Err(format!(
            "entry `{}` must be a regular file",
            manifest.entry.path
        ));
    }
    let digest = digest_tree(dir)?;
    Ok(LoadedExtension { manifest, digest })
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    entries: BTreeMap<String, DiscoveredExtension>,
}

impl Catalog {
    pub fn entries(&self) -> impl Iterator<Item = &DiscoveredExtension> {
        self.entries.values()
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&DiscoveredExtension> {
        self.entries.get(name)
    }

    pub fn refresh(&mut self, root: Option<&Path>) -> Result<bool, String> {
        let names = match root {
            Some(root) => list_extension_dirs(root)?,
            None => Vec::new(),
        };
        let mut next = BTreeMap::new();
        let mut changed = names.len() != self.entries.len();
        for (name, dir) in names {
            let fingerprint = fingerprint_tree(&dir).ok();
            let cached = self
                .entries
                .get(&name)
                .filter(|old| old.fingerprint.is_some() && old.fingerprint == fingerprint);
            let entry = match cached {
                Some(old) => old.clone(),
                None => {
                    changed = true;
                    DiscoveredExtension {
                        load: load_extension(&dir, &name),
                        name: name.clone(),
                        dir,
                        fingerprint,
                    }
                }
            };
            next.insert(name, entry);
        }
        changed |= next.keys().ne(self.entries.keys());
        self.entries = next;
        Ok(changed)
    }
}

pub fn list_extension_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("cannot read {}: {err}", root.display())),
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if name.starts_with('.') || !is_dir {
            continue;
        }
        dirs.push((name, entry.path()));
    }
    dirs.sort();
    if dirs.len() > MAX_EXTENSIONS {
        return Err(format!(
            "{} holds more than {MAX_EXTENSIONS} extensions",
            root.display()
        ));
    }
    Ok(dirs)
}

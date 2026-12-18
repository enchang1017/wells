use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::builtin;
use super::model::{LayoutProfile, parse_profile};
use super::panels::PanelRegistry;

pub const ENV_WELLS_LAYOUTS_DIR: &str = "WELLS_LAYOUTS_DIR";
pub const MAX_LAYOUT_FILE_BYTES: u64 = 256 * 1024;

static SAVE_TMP_NONCE: AtomicU64 = AtomicU64::new(0);

pub type DirScan = BTreeMap<String, Result<String, String>>;

#[must_use]
pub fn resolve_layouts_dir() -> Option<PathBuf> {
    resolve_layouts_dir_with_env(|key| std::env::var(key).ok())
}

#[must_use]
pub fn resolve_layouts_dir_with_env(get_env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(explicit) = get_env(ENV_WELLS_LAYOUTS_DIR) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = get_env("HOME")?;
    let home = home.trim();
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("wells")
            .join("layouts"),
    )
}

fn is_layout_file(name: &str) -> bool {
    name.ends_with(".json") && !name.starts_with('.')
}

fn read_layout_file(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|err| format!("could not read: {err}"))?;
    if meta.len() > MAX_LAYOUT_FILE_BYTES {
        return Err(format!(
            "file is larger than {} KiB",
            MAX_LAYOUT_FILE_BYTES / 1024
        ));
    }
    std::fs::read_to_string(path).map_err(|err| format!("could not read: {err}"))
}

pub fn scan_dir(dir: &Path) -> Result<DirScan, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(DirScan::new()),
        Err(err) => return Err(format!("could not list {}: {err}", dir.display())),
    };
    let mut scan = DirScan::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_layout_file(&name) && entry.path().is_file() {
            let contents = read_layout_file(&entry.path());
            scan.insert(name, contents);
        }
    }
    Ok(scan)
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserEntry {
    pub file: String,
    pub raw: Option<String>,
    pub profile: Option<LayoutProfile>,
    pub error: Option<String>,
    pub conflict: Option<String>,
    pub notes: Vec<String>,
}

impl UserEntry {
    #[must_use]
    pub fn usable(&self) -> Option<&LayoutProfile> {
        self.profile.as_ref().filter(|_| self.conflict.is_none())
    }

    #[must_use]
    pub fn problem(&self) -> Option<String> {
        self.conflict.clone().or_else(|| self.error.clone())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanDelta {
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub failed: Vec<String>,
}

impl ScanDelta {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty() && self.failed.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProfileStore {
    dir: Option<PathBuf>,
    entries: BTreeMap<String, UserEntry>,
}

impl ProfileStore {
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            entries: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn entries(&self) -> impl Iterator<Item = &UserEntry> {
        self.entries.values()
    }

    #[must_use]
    pub fn entry(&self, file: &str) -> Option<&UserEntry> {
        self.entries.get(file)
    }

    #[must_use]
    pub fn find_by_name(&self, name: &str) -> Option<&UserEntry> {
        let name = name.trim();
        self.entries.values().find(|entry| {
            entry
                .usable()
                .is_some_and(|p| p.name.eq_ignore_ascii_case(name))
        })
    }

    pub fn apply_scan(&mut self, scan: DirScan, registry: &PanelRegistry) -> ScanDelta {
        let mut delta = ScanDelta::default();
        let removed: Vec<String> = self
            .entries
            .keys()
            .filter(|file| !scan.contains_key(*file))
            .cloned()
            .collect();
        for file in removed {
            self.entries.remove(&file);
            delta.removed.push(file);
        }
        for (file, contents) in scan {
            self.apply_file(file, contents, registry, &mut delta);
        }
        self.resolve_conflicts();
        delta
    }

    pub fn reparse_all(&mut self, registry: &PanelRegistry) {
        let raws: Vec<(String, String)> = self
            .entries
            .values_mut()
            .filter_map(|entry| entry.raw.take().map(|raw| (entry.file.clone(), raw)))
            .collect();
        let mut delta = ScanDelta::default();
        for (file, raw) in raws {
            self.apply_file(file, Ok(raw), registry, &mut delta);
        }
        self.resolve_conflicts();
    }

    fn apply_file(
        &mut self,
        file: String,
        contents: Result<String, String>,
        registry: &PanelRegistry,
        delta: &mut ScanDelta,
    ) {
        let previous = self.entries.get(&file);
        let unchanged = match (&contents, previous) {
            (Ok(raw), Some(prev)) => prev.raw.as_deref() == Some(raw.as_str()),
            (Err(err), Some(prev)) => prev.error.as_deref() == Some(err.as_str()),
            (_, None) => false,
        };
        if unchanged {
            return;
        }
        let mut entry = previous.cloned().unwrap_or_else(|| UserEntry {
            file: file.clone(),
            raw: None,
            profile: None,
            error: None,
            conflict: None,
            notes: Vec::new(),
        });
        let parsed = contents.and_then(|raw| {
            entry.raw = Some(raw.clone());
            parse_profile(&raw, registry)
        });
        match parsed {
            Ok(parsed) => {
                entry.profile = Some(parsed.profile);
                entry.notes = parsed.notes;
                entry.error = None;
                delta.changed.push(file.clone());
            }
            Err(err) => {
                entry.error = Some(err);
                delta.failed.push(file.clone());
            }
        }
        self.entries.insert(file, entry);
    }

    fn resolve_conflicts(&mut self) {
        let mut claimed: Vec<String> = Vec::new();
        for entry in self.entries.values_mut() {
            entry.conflict = None;
            let Some(profile) = &entry.profile else {
                continue;
            };
            let lower = profile.name.to_lowercase();
            if builtin::builtin(&profile.name).is_some() {
                entry.conflict = Some(format!(
                    "the name “{}” is reserved for a built-in layout",
                    profile.name
                ));
            } else if claimed.contains(&lower) {
                entry.conflict = Some(format!(
                    "another layout file already uses the name “{}”",
                    profile.name
                ));
            } else {
                claimed.push(lower);
            }
        }
    }

    #[must_use]
    pub fn allocate_file_name(&self, name: &str) -> String {
        let base = slugify(name);
        let taken = |candidate: &str| {
            self.entries.contains_key(candidate)
                || self
                    .dir
                    .as_ref()
                    .is_some_and(|dir| dir.join(candidate).exists())
        };
        let mut candidate = format!("{base}.json");
        let mut n = 2;
        while taken(&candidate) {
            candidate = format!("{base}-{n}.json");
            n += 1;
        }
        candidate
    }

    pub fn write(&mut self, file: &str, profile: &LayoutProfile) -> Result<(), String> {
        let Some(dir) = self.dir.clone() else {
            return Err("no layouts folder is configured (HOME is not set)".to_owned());
        };
        let payload = profile.to_json_pretty()?;
        write_atomic(&dir, file, &payload)?;
        self.entries.insert(
            file.to_owned(),
            UserEntry {
                file: file.to_owned(),
                raw: Some(payload),
                profile: Some(profile.clone()),
                error: None,
                conflict: None,
                notes: Vec::new(),
            },
        );
        self.resolve_conflicts();
        Ok(())
    }

    pub fn remove(&mut self, file: &str) -> Result<(), String> {
        let Some(dir) = self.dir.as_ref() else {
            return Err("no layouts folder is configured".to_owned());
        };
        let path = dir.join(file);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("could not delete {}: {err}", path.display())),
        }
        self.entries.remove(file);
        self.resolve_conflicts();
        Ok(())
    }
}

#[must_use]
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug: String = slug.chars().take(48).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "layout".to_owned()
    } else {
        slug.to_owned()
    }
}

fn write_atomic(dir: &Path, file: &str, payload: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("could not create {}: {err}", dir.display()))?;
    let path = dir.join(file);
    let nonce = SAVE_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{file}.{}.{nonce}.tmp", std::process::id()));
    std::fs::write(&tmp, payload.as_bytes())
        .map_err(|err| format!("could not write {}: {err}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not save {}: {err}", path.display()));
    }
    Ok(())
}

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

const SKILL_FILE: &str = "SKILL.md";
const BUNDLED_MANIFEST: &str = ".bundled_manifest";
const HUB_LOCK: &str = ".hub/lock.json";
const MAX_SCAN_DEPTH: usize = 3;
const HEADER_BYTES: u64 = 16 * 1024;

const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".github",
    ".hub",
    ".archive",
    ".curator_backups",
    ".locks",
    ".hermes-dist",
    ".venv",
    "venv",
    "node_modules",
    "site-packages",
    "__pycache__",
    ".tox",
    ".nox",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
];

const SUPPORT_DIRS: &[&str] = &["references", "templates", "assets", "scripts"];

pub(super) fn find_name_clash(skills_dir: &Path, name: &str) -> Result<Option<String>, String> {
    if bundled_names(skills_dir)?.iter().any(|n| n == name) {
        return Ok(Some(format!(
            "Hermes lists a bundled skill named `{name}` in {BUNDLED_MANIFEST}"
        )));
    }
    if hub_has(skills_dir, name)? {
        return Ok(Some(format!(
            "a skill named `{name}` was installed from the Hermes hub"
        )));
    }
    let scan = Scan {
        managed: skills_dir.join(name),
        name,
    };
    Ok(scan.dir(skills_dir, 0)?.map(|dir| {
        let rel = dir.strip_prefix(skills_dir).unwrap_or(&dir);
        format!(
            "{} is also named `{name}`; Hermes would refuse two different `{name}` skills in the same tier",
            rel.display()
        )
    }))
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            Ok(Some(text.trim_start_matches('\u{feff}').to_owned()))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

fn bundled_names(skills_dir: &Path) -> Result<Vec<String>, String> {
    let text = read_optional(&skills_dir.join(BUNDLED_MANIFEST))?.unwrap_or_default();
    Ok(text
        .lines()
        .filter_map(|line| line.split(':').next())
        .map(|name| name.trim().to_owned())
        .collect())
}

fn hub_has(skills_dir: &Path, name: &str) -> Result<bool, String> {
    let path = skills_dir.join(HUB_LOCK);
    let Some(text) = read_optional(&path)? else {
        return Ok(false);
    };
    let doc: Value = serde_json::from_str(&text)
        .map_err(|err| format!("{} is not valid JSON: {err}", path.display()))?;
    Ok(doc["installed"]
        .as_object()
        .is_some_and(|installed| installed.contains_key(name)))
}

struct Scan<'a> {
    managed: PathBuf,
    name: &'a str,
}

impl Scan<'_> {
    fn dir(&self, dir: &Path, depth: usize) -> Result<Option<PathBuf>, String> {
        let skill_md = dir.join(SKILL_FILE);
        let is_skill = skill_md.is_file();
        if is_skill && skill_name(&skill_md, dir)? == self.name {
            return Ok(Some(dir.to_path_buf()));
        }
        if depth == MAX_SCAN_DEPTH {
            return Ok(None);
        }
        for child in self.children(dir, is_skill)? {
            if let Some(hit) = self.dir(&child, depth + 1)? {
                return Ok(Some(hit));
            }
        }
        Ok(None)
    }

    fn children(&self, dir: &Path, is_skill: bool) -> Result<Vec<PathBuf>, String> {
        let cannot_read = |err| format!("cannot read {}: {err}", dir.display());
        let entries = fs::read_dir(dir)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(cannot_read)?;
        let mut dirs: Vec<PathBuf> = entries
            .iter()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !EXCLUDED_DIRS.contains(&name.as_ref())
                    && !(is_skill && SUPPORT_DIRS.contains(&name.as_ref()))
            })
            .map(fs::DirEntry::path)
            .filter(|path| *path != self.managed && path.is_dir())
            .collect();
        dirs.sort();
        Ok(dirs)
    }
}

fn skill_name(skill_md: &Path, dir: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(skill_md)
        .and_then(|file| file.take(HEADER_BYTES).read_to_end(&mut bytes))
        .map_err(|err| format!("cannot read {}: {err}", skill_md.display()))?;
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(declared_name(&String::from_utf8_lossy(&bytes)).unwrap_or(folder))
}

pub(super) fn declared_name(text: &str) -> Option<String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "---")
        .skip(1)
        .take_while(|line| *line != "---")
        .filter_map(|line| line.strip_prefix("name:"))
        .map(|raw| raw.split(" #").next().unwrap_or(raw))
        .map(|raw| raw.trim().trim_matches(['"', '\'']).to_owned())
        .find(|name| !name.is_empty())
}

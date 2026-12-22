use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::fsio::write_atomic;

const GIT_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    for var in GIT_REPO_ENV {
        cmd.env_remove(var);
    }
    let out = cmd
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim_end_matches(['\n', '\r']);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn resolve_project_root(cwd: &Path) -> PathBuf {
    git(cwd, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.to_path_buf())
}

pub fn git_exclude_path(repo: &Path) -> Option<PathBuf> {
    let raw = git(repo, &["rev-parse", "--git-path", "info/exclude"])?;
    let path = PathBuf::from(raw);
    Some(if path.is_absolute() {
        path
    } else {
        repo.join(path)
    })
}

pub fn append_exclude_lines(existing: &str, lines: &[String]) -> Option<String> {
    let present: Vec<&str> = existing.lines().map(str::trim).collect();
    let missing: Vec<&String> = lines
        .iter()
        .filter(|line| !present.contains(&line.as_str()))
        .fold(Vec::new(), |mut acc, line| {
            if !acc.contains(&line) {
                acc.push(line);
            }
            acc
        });
    if missing.is_empty() {
        return None;
    }
    let mut out = existing.to_owned();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for line in missing {
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

pub(crate) fn update_git_exclude(repo: &Path, lines: &[String]) -> Result<bool, String> {
    let Some(path) = git_exclude_path(repo) else {
        return Ok(false);
    };
    let existing = fs::read_to_string(&path).unwrap_or_default();
    match append_exclude_lines(&existing, lines) {
        Some(next) => write_atomic(&path, next.as_bytes(), false).map(|()| true),
        None => Ok(false),
    }
}

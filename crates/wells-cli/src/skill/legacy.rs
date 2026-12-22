use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use wells_core::skills::WELLS_SKILL_FILES;
use wells_core::skills::builtin::{WELLS_FILES, builtin_file};

use crate::hooks::write_file_atomically;

pub use wells_core::skills::EMBEDDED_SKILL_MD;

pub const SKILL_DIR_NAME: &str = "wells";
pub const SKILL_FILE_NAME: &str = "SKILL.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirState {
    Installed,
    Updated,
    Unchanged,
}

impl DirState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

pub fn print_payload(file: Option<&str>, all: bool) -> Result<Vec<u8>, String> {
    if all {
        return Ok(all_files_text().into_bytes());
    }
    let rel = file.unwrap_or(SKILL_FILE_NAME);
    builtin_file(SKILL_DIR_NAME, rel)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| {
            let known: Vec<&str> = WELLS_FILES.iter().map(|(path, _)| *path).collect();
            format!(
                "the built-in wells skill has no {rel}; files: {}",
                known.join(", ")
            )
        })
}

fn all_files_text() -> String {
    WELLS_SKILL_FILES
        .iter()
        .enumerate()
        .map(|(index, (rel, text))| {
            let body = if *rel == SKILL_FILE_NAME {
                (*text).to_owned()
            } else {
                format!("<!-- wells skill file: {rel} -->\n\n{text}")
            };
            if index == 0 {
                body
            } else {
                format!("\n{body}")
            }
        })
        .collect()
}

pub fn handle_print(file: Option<&str>, all: bool) -> ExitCode {
    let bytes = match print_payload(file, all) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };
    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(&bytes).and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.kind() == ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: failed writing the skill to stdout: {err}");
            ExitCode::FAILURE
        }
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

pub fn install_into_dir(root: &Path, dry_run: bool) -> Result<(PathBuf, DirState), String> {
    if root.as_os_str().is_empty() {
        return Err("custom skill directory (--dir) must not be empty".to_owned());
    }
    let skill_dir = root.join(SKILL_DIR_NAME);
    let mut state = DirState::Unchanged;
    for (rel, bytes) in WELLS_FILES {
        let path = skill_dir.join(rel);
        let file_state = match read_optional(&path)? {
            None => DirState::Installed,
            Some(existing) if existing.as_slice() == *bytes => DirState::Unchanged,
            Some(_) => DirState::Updated,
        };
        if file_state != DirState::Unchanged {
            if state == DirState::Unchanged {
                state = file_state;
            }
            if !dry_run {
                write_with_parent(&path, bytes)?;
            }
        }
    }
    Ok((skill_dir.join(SKILL_FILE_NAME), state))
}

fn write_with_parent(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create skill directory {}: {err}",
                parent.display()
            )
        })?;
    }
    write_file_atomically(path, bytes)
}

pub fn dir_status(root: &Path) -> Result<(PathBuf, &'static str, Option<usize>), String> {
    if root.as_os_str().is_empty() {
        return Err("custom skill directory (--dir) must not be empty".to_owned());
    }
    let path = root.join(SKILL_DIR_NAME).join(SKILL_FILE_NAME);
    let status = match read_optional(&path)? {
        None => ("missing", None),
        Some(bytes) if bytes == EMBEDDED_SKILL_MD.as_bytes() => ("up_to_date", Some(bytes.len())),
        Some(bytes) => ("outdated", Some(bytes.len())),
    };
    Ok((path, status.0, status.1))
}

pub fn handle_install_dir(dir: &Path, dry_run: bool, as_json: bool) -> ExitCode {
    let (path, state) = match install_into_dir(dir, dry_run) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let bytes = EMBEDDED_SKILL_MD.len();
    if as_json {
        let payload = json!({
            "dry_run": dry_run,
            "expected_bytes": bytes,
            "results": [{"target": "custom", "path": path.to_string_lossy(), "status": state.as_str(), "bytes": bytes}],
        });
        print_json(&payload);
    } else {
        let prefix = if dry_run { "dry-run " } else { "" };
        println!(
            "[{prefix}{}] custom -> {} ({bytes} bytes)",
            state.as_str(),
            path.display()
        );
    }
    ExitCode::SUCCESS
}

pub fn handle_status_dir(dir: &Path, as_json: bool) -> ExitCode {
    let (path, status, bytes) = match dir_status(dir) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if as_json {
        let payload = json!({
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "targets": [{"target": "custom", "path": path.to_string_lossy(), "status": status, "bytes": bytes}],
        });
        print_json(&payload);
    } else {
        let size = bytes.map_or_else(|| "not installed".to_owned(), |n| format!("{n} bytes"));
        println!("[{status}] custom -> {} ({size})", path.display());
    }
    ExitCode::SUCCESS
}

pub fn print_json(payload: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".to_owned())
    );
}

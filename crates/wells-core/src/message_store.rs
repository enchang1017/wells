use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::CoreError;
use crate::statefile::write_bytes_atomic;

pub const MESSAGES_DIR: &str = "messages";
pub const MAX_MESSAGE_FILES_PER_TARGET: usize = 200;
pub const MESSAGE_FILE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const MAX_COMPONENT_CHARS: usize = 64;

pub fn safe_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(MAX_COMPONENT_CHARS)
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '-');
    if trimmed.is_empty() {
        "unknown".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn message_file_path(state_dir: &Path, to: &str, from: &str, now_ms: u64) -> PathBuf {
    state_dir
        .join(MESSAGES_DIR)
        .join(safe_component(to))
        .join(format!("{now_ms}-{}.md", safe_component(from)))
}

pub fn write_message_file(
    state_dir: &Path,
    to: &str,
    from: &str,
    now_ms: u64,
    body: &str,
) -> Result<PathBuf, CoreError> {
    let path = unique_path(message_file_path(state_dir, to, from, now_ms));
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let mut bytes = body.as_bytes().to_vec();
    if !body.ends_with('\n') {
        bytes.push(b'\n');
    }
    write_bytes_atomic(&path, &bytes)?;
    prune_message_dir(
        &dir,
        SystemTime::now(),
        MAX_MESSAGE_FILES_PER_TARGET,
        MESSAGE_FILE_MAX_AGE,
    );
    Ok(path)
}

fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    (1..)
        .map(|n| path.with_file_name(format!("{stem}-{n}.md")))
        .find(|candidate| !candidate.exists())
        .expect("unbounded suffix search")
}

pub fn prune_message_dir(dir: &Path, now: SystemTime, keep: usize, max_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "md"))
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, e.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut removed = 0;
    for (index, (modified, path)) in files.iter().enumerate() {
        let too_old = now.duration_since(*modified).unwrap_or_default() > max_age;
        if (index >= keep || too_old) && fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    removed
}

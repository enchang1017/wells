//! Bounded, redacted tails of Wells' own logs (`WELLS_LOG_DIR`) and of log files the user listed
//! in `devtools.json`. Files are only opened for reading.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::redact::redact_line;

pub const LOG_TAIL_LINES: usize = 400;
pub const LOG_TAIL_BYTES: u64 = 512 * 1024;
pub const MAX_LOG_FILES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

/// Regular files directly inside `dir`, newest name order, capped.
pub fn list_log_files(dir: &Path) -> Result<Vec<LogFile>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
    let mut files: Vec<LogFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| LogFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: entry.path(),
                size: meta.len(),
            })
        })
        .filter(|f| !f.name.starts_with('.'))
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files.truncate(MAX_LOG_FILES);
    Ok(files)
}

/// The last `max_lines` lines of `path`, reading at most [`LOG_TAIL_BYTES`] from its end.
pub fn tail_file(path: &Path, max_lines: usize) -> Result<Vec<String>, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path).map_err(|err| format!("cannot open {shown}: {err}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    let mut file = File::open(path).map_err(|err| format!("cannot open {shown}: {err}"))?;
    let len = meta.len();
    let start = len.saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))
        .map_err(|err| format!("cannot read {shown}: {err}"))?;
    let mut bytes = Vec::new();
    file.take(LOG_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read {shown}: {err}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(max_lines);
    Ok(lines[skip..].iter().map(|l| redact_line(l)).collect())
}

/// Case-insensitive substring filter; an empty query keeps every line.
#[must_use]
pub fn filter_lines(lines: &[String], query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return lines.to_vec();
    }
    lines
        .iter()
        .filter(|l| l.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

use std::path::Path;

use super::run::{ReviewOptions, RunError, run_bounded};
use crate::panels::GitFile;

pub const DIFF_MAX_LINES: usize = 800;
pub const DIFF_MAX_BYTES: usize = 1024 * 1024;
pub const DIFF_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Meta,
    Hunk,
    Added,
    Removed,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub total_lines: usize,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    pub complete: bool,
}

impl FileDiff {
    #[must_use]
    pub fn hidden(&self) -> usize {
        self.total_lines.saturating_sub(self.lines.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffState {
    Diff(FileDiff),
    NoChanges(String),
    TimedOut(String),
    Failed(String),
}

fn classify(line: &str, in_hunk: &mut bool) -> DiffLineKind {
    if line.starts_with("diff --git") {
        *in_hunk = false;
        return DiffLineKind::Meta;
    }
    if line.starts_with("@@") {
        *in_hunk = true;
        return DiffLineKind::Hunk;
    }
    if !*in_hunk {
        return DiffLineKind::Meta;
    }
    match line.as_bytes().first() {
        Some(b'+') => DiffLineKind::Added,
        Some(b'-') => DiffLineKind::Removed,
        Some(b'\\') => DiffLineKind::Meta,
        _ => DiffLineKind::Context,
    }
}

fn clip(line: &str, max_chars: usize) -> String {
    let line = line.trim_end_matches('\r');
    if line.chars().count() <= max_chars {
        return line.replace('\t', "    ");
    }
    let mut clipped: String = line.chars().take(max_chars).collect();
    clipped.push('…');
    clipped.replace('\t', "    ")
}

/// Parses unified diff output, keeping at most `max_lines` lines of `line_chars` characters.
#[must_use]
pub fn parse_unified_diff(
    raw: &[u8],
    path: &str,
    max_lines: usize,
    line_chars: usize,
    complete: bool,
) -> FileDiff {
    let text = String::from_utf8_lossy(raw);
    let mut diff = FileDiff {
        path: path.to_owned(),
        complete,
        ..FileDiff::default()
    };
    let mut in_hunk = false;
    for line in text.lines() {
        let kind = classify(line, &mut in_hunk);
        diff.binary |= kind == DiffLineKind::Meta && line.starts_with("Binary files");
        diff.added += usize::from(kind == DiffLineKind::Added);
        diff.removed += usize::from(kind == DiffLineKind::Removed);
        diff.total_lines += 1;
        if diff.lines.len() < max_lines {
            diff.lines.push(DiffLine {
                kind,
                text: clip(line, line_chars),
            });
        }
    }
    diff
}

/// `git` arguments that diff `file` against `HEAD`, or against nothing when it is new.
#[must_use]
pub fn diff_args(file: &GitFile, has_commits: bool) -> Vec<String> {
    let mut args: Vec<String> = ["diff", "--no-color", "--no-ext-diff"]
        .map(str::to_owned)
        .to_vec();
    if file.is_untracked() || !has_commits {
        args.extend(["--no-index", "--", "/dev/null", &file.path].map(str::to_owned));
        return args;
    }
    args.extend(["--find-renames", "HEAD", "--"].map(str::to_owned));
    args.extend(file.orig_path.iter().cloned());
    args.push(file.path.clone());
    args
}

/// Loads a bounded unified diff of one changed file. Blocking: call off the UI thread.
#[must_use]
pub fn load_file_diff(
    dir: &Path,
    file: &GitFile,
    has_commits: bool,
    options: &ReviewOptions,
) -> DiffState {
    let args = diff_args(file, has_commits);
    let no_index = args.iter().any(|a| a == "--no-index");
    let mut command = options.git_command(dir);
    command.args(&args);
    match run_bounded(command, options.git_timeout, DIFF_MAX_BYTES) {
        Ok(out) if out.status.success() || (no_index && out.status.code() == Some(1)) => {
            if out.stdout.is_empty() {
                return DiffState::NoChanges(file.path.clone());
            }
            DiffState::Diff(parse_unified_diff(
                &out.stdout,
                &file.path,
                DIFF_MAX_LINES,
                DIFF_LINE_CHARS,
                !out.overflow,
            ))
        }
        Ok(out) => DiffState::Failed(out.first_error_line()),
        Err(RunError::NotFound) => DiffState::Failed("git is not installed or not on PATH".into()),
        Err(RunError::TimedOut(after)) => DiffState::TimedOut(format!(
            "git diff of {} took longer than {}s",
            file.path,
            after.as_secs()
        )),
        Err(RunError::Failed(message)) => DiffState::Failed(message),
    }
}

use std::path::Path;

use super::run::{ReviewOptions, git_query};

pub const SUMMARY_SOFT_LIMIT: usize = 72;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitRequest {
    pub message: String,
    pub amend: bool,
}

/// Normalizes line endings and drops trailing whitespace and trailing blank lines.
#[must_use]
pub fn normalize_message(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.trim_end_matches(['\r', ' ', '\t']))
        .collect();
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(0, |i| i + 1);
    let start = lines
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(end);
    lines[start..end].join("\n")
}

#[must_use]
pub fn summary_line(message: &str) -> &str {
    message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// A gentle warning for long summaries; `None` when the summary fits.
#[must_use]
pub fn summary_hint(message: &str) -> Option<String> {
    let count = summary_line(message).chars().count();
    (count > SUMMARY_SOFT_LIMIT).then(|| {
        format!("Summary is {count} characters; keep the first line under {SUMMARY_SOFT_LIMIT}")
    })
}

/// Checks a commit before it runs.
pub fn validate_commit(request: &CommitRequest, has_staged: bool) -> Result<(), String> {
    let message = normalize_message(&request.message);
    if message.is_empty() && !request.amend {
        return Err("Write a commit message first (the first line is the summary)".to_owned());
    }
    if !has_staged && !request.amend {
        return Err("Nothing is staged: stage files or hunks first".to_owned());
    }
    Ok(())
}

/// `git commit` arguments and the message fed on stdin (`-F -`). Hooks always run.
#[must_use]
pub fn commit_args(request: &CommitRequest) -> (Vec<String>, Option<String>) {
    let message = normalize_message(&request.message);
    let mut args = vec!["commit".to_owned()];
    if request.amend {
        args.push("--amend".to_owned());
    }
    if message.is_empty() {
        args.push("--no-edit".to_owned());
        return (args, None);
    }
    args.extend(["-F".to_owned(), "-".to_owned()]);
    (args, Some(format!("{message}\n")))
}

/// The full message of `HEAD`, used to prefill an amend. Blocking.
pub fn last_commit_message(root: &Path, options: &ReviewOptions) -> Result<String, String> {
    let out = git_query(root, &["log", "-1", "--format=%B"], options, 64 * 1024)?;
    Ok(normalize_message(&out.stdout_text()))
}

use std::path::Path;

use super::run::{ReviewOptions, git_query};

const BRANCH_MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchStatus {
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub has_commits: bool,
    pub dirty: bool,
}

impl BranchStatus {
    #[must_use]
    pub fn name(&self) -> &str {
        self.head.as_deref().unwrap_or("detached")
    }

    #[must_use]
    pub fn label(&self) -> String {
        let mut label = self.name().to_owned();
        if self.ahead > 0 {
            label.push_str(&format!(" ↑{}", self.ahead));
        }
        if self.behind > 0 {
            label.push_str(&format!(" ↓{}", self.behind));
        }
        label
    }

    #[must_use]
    pub fn tracking(&self) -> String {
        match &self.upstream {
            None if self.head.is_none() => "detached HEAD".to_owned(),
            None => "no upstream (not pushed)".to_owned(),
            Some(up) if self.ahead == 0 && self.behind == 0 => format!("up to date with {up}"),
            Some(up) => format!("{} ahead, {} behind {up}", self.ahead, self.behind),
        }
    }

    #[must_use]
    pub fn upstream_remote(&self) -> Option<&str> {
        let upstream = self.upstream.as_deref()?;
        upstream.split_once('/').map(|(remote, _)| remote)
    }
}

fn parse_ab(value: &str) -> (u32, u32) {
    let mut parts = value.split_whitespace();
    let ahead = parts
        .next()
        .and_then(|a| a.strip_prefix('+'))
        .and_then(|a| a.parse().ok());
    let behind = parts
        .next()
        .and_then(|b| b.strip_prefix('-'))
        .and_then(|b| b.parse().ok());
    (ahead.unwrap_or(0), behind.unwrap_or(0))
}

/// Parses the headers and entries of `git status --porcelain=v2 --branch`.
#[must_use]
pub fn parse_porcelain_v2(raw: &str) -> BranchStatus {
    let mut status = BranchStatus::default();
    for line in raw.lines() {
        let Some(header) = line.strip_prefix("# ") else {
            status.dirty |= !line.trim().is_empty();
            continue;
        };
        let Some((key, value)) = header.split_once(' ') else {
            continue;
        };
        match key {
            "branch.oid" => status.has_commits = value.trim() != "(initial)",
            "branch.head" if value.trim() != "(detached)" => {
                status.head = Some(value.trim().to_owned());
            }
            "branch.upstream" => status.upstream = Some(value.trim().to_owned()),
            "branch.ab" => (status.ahead, status.behind) = parse_ab(value),
            _ => {}
        }
    }
    status
}

/// Reads branch, upstream and ahead/behind for `dir`. Blocking: call off the UI thread.
pub fn load_branch_status(dir: &Path, options: &ReviewOptions) -> Result<BranchStatus, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--untracked-files=no",
    ];
    let captured = git_query(dir, &args, options, BRANCH_MAX_BYTES)?;
    Ok(parse_porcelain_v2(&captured.stdout_text()))
}

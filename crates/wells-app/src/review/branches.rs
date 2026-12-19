use std::path::Path;

use super::run::{ReviewOptions, git_query};

pub const BRANCH_LIST_MAX: usize = 500;
const FIELD: char = '\u{1f}';
const REF_FORMAT: &str = "--format=%(refname)%1f%(refname:short)%1f%(objectname:short)%1f%(upstream:short)%1f%(HEAD)%1f%(upstream:track,nobracket)%1f%(contents:subject)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    pub name: String,
    pub remote: bool,
    pub sha: String,
    pub upstream: Option<String>,
    pub current: bool,
    pub track: String,
    pub subject: String,
}

impl BranchRef {
    /// The local branch name a remote-tracking branch maps to (`origin/feat` → `feat`).
    #[must_use]
    pub fn local_name(&self) -> &str {
        if self.remote {
            self.name
                .split_once('/')
                .map_or(&self.name, |(_, rest)| rest)
        } else {
            &self.name
        }
    }
}

fn parse_ref(line: &str) -> Option<BranchRef> {
    let fields: Vec<&str> = line.splitn(7, FIELD).collect();
    let [full, short, sha, upstream, head, track, subject] = fields.as_slice() else {
        return None;
    };
    let remote = full.starts_with("refs/remotes/");
    if remote && full.ends_with("/HEAD") {
        return None;
    }
    if !remote && !full.starts_with("refs/heads/") {
        return None;
    }
    Some(BranchRef {
        name: (*short).to_owned(),
        remote,
        sha: (*sha).to_owned(),
        upstream: Some((*upstream).to_owned()).filter(|u| !u.is_empty()),
        current: head.trim() == "*",
        track: (*track).to_owned(),
        subject: (*subject).to_owned(),
    })
}

/// Parses `git for-each-ref` output (fields joined by U+001F): local branches first.
#[must_use]
pub fn parse_branch_refs(raw: &str, max: usize) -> Vec<BranchRef> {
    let mut refs: Vec<BranchRef> = raw.lines().filter_map(parse_ref).collect();
    refs.sort_by_key(|r| r.remote);
    refs.truncate(max);
    refs
}

/// Lists local and remote-tracking branches, most recent first. Blocking.
pub fn load_branches(root: &Path, options: &ReviewOptions) -> Result<Vec<BranchRef>, String> {
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        REF_FORMAT,
        "refs/heads",
        "refs/remotes",
    ];
    let out = git_query(root, &args, options, 2 * 1024 * 1024)?;
    Ok(parse_branch_refs(&out.stdout_text(), BRANCH_LIST_MAX))
}

/// Rejects names git would refuse (`git check-ref-format --branch` rules, simplified).
pub fn validate_branch_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let bad = name.is_empty()
        || name.starts_with(['-', '/', '.'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name == "@"
        || name.contains("/.")
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c));
    if bad {
        return Err(format!("`{name}` is not a valid branch name"));
    }
    Ok(name.to_owned())
}

/// `git switch` arguments; a remote branch with no local copy gets a tracking branch.
#[must_use]
pub fn switch_args(target: &BranchRef, all: &[BranchRef]) -> Vec<String> {
    let local = target.local_name();
    let has_local = all.iter().any(|b| !b.remote && b.name == local);
    if target.remote && !has_local {
        return ["switch", "--track", target.name.as_str()]
            .map(str::to_owned)
            .to_vec();
    }
    vec!["switch".to_owned(), local.to_owned()]
}

#[must_use]
pub fn create_branch_args(name: &str, start: Option<&str>) -> Vec<String> {
    let mut args = vec!["switch".to_owned(), "-c".to_owned(), name.to_owned()];
    args.extend(start.map(str::to_owned));
    args
}

#[must_use]
pub fn delete_branch_args(name: &str, force: bool) -> Vec<String> {
    let flag = if force { "-D" } else { "-d" };
    ["branch", flag, "--", name].map(str::to_owned).to_vec()
}

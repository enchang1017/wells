use std::path::Path;

use super::branch::BranchStatus;
use super::run::{ReviewOptions, git_query};

pub const PUSH_PREVIEW_MAX: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPreview {
    pub remote: String,
    pub branch: String,
    pub remote_branch: String,
    pub set_upstream: bool,
    pub commits: Vec<String>,
    pub more: bool,
}

impl PushPreview {
    /// `git push` arguments. There is deliberately no way to force.
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        let mut args = vec!["push".to_owned()];
        if self.set_upstream {
            args.push("--set-upstream".to_owned());
        }
        args.push(self.remote.clone());
        args.push(format!("HEAD:refs/heads/{}", self.remote_branch));
        args
    }

    #[must_use]
    pub fn command_line(&self) -> String {
        format!("git {}", self.args().join(" "))
    }

    #[must_use]
    pub fn target(&self) -> String {
        format!("{}/{}", self.remote, self.remote_branch)
    }
}

/// Picks the push remote: the upstream's, `remote.pushDefault`, the only remote, or `origin`.
pub fn choose_push_remote(
    remotes: &[String],
    upstream_remote: Option<&str>,
    push_default: Option<&str>,
) -> Result<String, String> {
    if remotes.is_empty() {
        return Err("No git remote: add one in a terminal (git remote add origin <url>)".into());
    }
    let known = |name: &str| remotes.iter().any(|r| r == name);
    for candidate in [upstream_remote, push_default].into_iter().flatten() {
        if known(candidate) {
            return Ok(candidate.to_owned());
        }
    }
    if remotes.len() == 1 {
        return Ok(remotes[0].clone());
    }
    if known("origin") {
        return Ok("origin".to_owned());
    }
    Err(format!(
        "Several remotes ({}) and no upstream: push once in a terminal with -u",
        remotes.join(", ")
    ))
}

pub fn list_remotes(root: &Path, options: &ReviewOptions) -> Result<Vec<String>, String> {
    let out = git_query(root, &["remote"], options, 64 * 1024)?;
    Ok(out
        .stdout_text()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

fn config_value(root: &Path, key: &str, options: &ReviewOptions) -> Option<String> {
    git_query(root, &["config", "--get", key], options, 4096)
        .ok()
        .map(|out| out.stdout_text().trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn split_upstream<'a>(upstream: &'a str, remotes: &[String]) -> Option<(&'a str, &'a str)> {
    remotes
        .iter()
        .filter_map(|remote| {
            let rest = upstream.strip_prefix(remote.as_str())?.strip_prefix('/')?;
            Some((&upstream[..remote.len()], rest))
        })
        .max_by_key(|(remote, _)| remote.len())
}

fn pending_commits(
    root: &Path,
    range: &[String],
    options: &ReviewOptions,
) -> Result<(Vec<String>, bool), String> {
    let count = format!("-n{}", PUSH_PREVIEW_MAX + 1);
    let mut args: Vec<&str> = vec!["log", "--no-color", "--format=%h %s", &count];
    args.extend(range.iter().map(String::as_str));
    args.push("--");
    let out = git_query(root, &args, options, 512 * 1024)?;
    let mut commits: Vec<String> = out.stdout_text().lines().map(str::to_owned).collect();
    let more = commits.len() > PUSH_PREVIEW_MAX;
    commits.truncate(PUSH_PREVIEW_MAX);
    Ok((commits, more))
}

/// What `git push` would do for the checked-out branch, for the confirm dialog. Blocking.
pub fn build_push_preview(
    root: &Path,
    branch: &BranchStatus,
    options: &ReviewOptions,
) -> Result<PushPreview, String> {
    let head = branch
        .head
        .clone()
        .ok_or("Detached HEAD: switch to a branch before pushing")?;
    if !branch.has_commits {
        return Err(format!("Nothing to push: {head} has no commits yet"));
    }
    let remotes = list_remotes(root, options)?;
    let tracked = branch
        .upstream
        .as_deref()
        .and_then(|up| split_upstream(up, &remotes));
    let (remote, remote_branch, set_upstream, range) = match tracked {
        Some((remote, upstream_branch)) => (
            remote.to_owned(),
            upstream_branch.to_owned(),
            false,
            vec!["@{upstream}..HEAD".to_owned()],
        ),
        None => {
            let push_default = config_value(root, "remote.pushDefault", options);
            let remote = choose_push_remote(&remotes, None, push_default.as_deref())?;
            let range = ["HEAD", "--not", &format!("--remotes={remote}")].map(str::to_owned);
            (remote, head.clone(), true, range.to_vec())
        }
    };
    let (commits, more) = pending_commits(root, &range, options)?;
    if commits.is_empty() && !set_upstream {
        return Err(format!(
            "Nothing to push: {head} is up to date with {remote}/{remote_branch}"
        ));
    }
    Ok(PushPreview {
        remote,
        branch: head,
        remote_branch,
        set_upstream,
        commits,
        more,
    })
}

/// `git pull` that never merges or rebases: fast-forward only.
#[must_use]
pub fn pull_args() -> Vec<String> {
    ["pull", "--ff-only", "--no-rebase"]
        .map(str::to_owned)
        .to_vec()
}

#[must_use]
pub fn fetch_args() -> Vec<String> {
    vec!["fetch".to_owned()]
}

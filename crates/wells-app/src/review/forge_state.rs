use std::path::Path;

use super::branch::BranchStatus;
use super::forge::{
    ForgeKind, PullRequest, classify_host, parse_gh_pr, parse_glab_mr, remote_host,
};
use super::run::{Captured, ReviewOptions, RunError, git_query, run_bounded};

const FORGE_MAX_BYTES: usize = 1024 * 1024;
const GH_FIELDS: &str = "number,title,state,url,isDraft,statusCheckRollup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeState {
    NoRemote,
    Unsupported(String),
    NoBranch,
    CliMissing(ForgeKind),
    NotAuthenticated(ForgeKind, String),
    NoPermission(ForgeKind, String),
    NoPullRequest(ForgeKind, String),
    Ready(PullRequest),
    TimedOut(ForgeKind),
    Failed(ForgeKind, String),
}

impl ForgeState {
    #[must_use]
    pub fn pull_request(&self) -> Option<&PullRequest> {
        match self {
            Self::Ready(pr) => Some(pr),
            _ => None,
        }
    }

    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::NoRemote => "No git remote: nothing to review on a forge".to_owned(),
            Self::Unsupported(host) => {
                format!("Unsupported remote {host}: PR/MR status needs GitHub or GitLab")
            }
            Self::NoBranch => "Detached HEAD: check out a branch to see its PR/MR".to_owned(),
            Self::CliMissing(kind) => format!(
                "Install the `{}` CLI to see {} status (Wells stores no tokens)",
                kind.cli(),
                kind.noun()
            ),
            Self::NotAuthenticated(kind, _) => format!(
                "`{}` is not logged in: run `{}` in a terminal",
                kind.cli(),
                kind.login_hint()
            ),
            Self::NoPermission(kind, detail) => {
                format!(
                    "`{}` has no access to this repository: {detail}",
                    kind.cli()
                )
            }
            Self::NoPullRequest(kind, branch) => format!("No {} for {branch}", kind.noun()),
            Self::Ready(pr) => pr.summary(),
            Self::TimedOut(kind) => format!("`{}` did not answer in time", kind.cli()),
            Self::Failed(kind, message) => format!("`{}` failed: {message}", kind.cli()),
        }
    }
}

/// Maps a failed `gh`/`glab` call to a user-facing state from its stderr.
#[must_use]
pub fn classify_cli_error(kind: ForgeKind, branch: &str, stderr: &str) -> ForgeState {
    let lower = stderr.to_ascii_lowercase();
    let detail = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_owned();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&[
        "no pull requests found",
        "no open merge request",
        "no merge request",
    ]) {
        ForgeState::NoPullRequest(kind, branch.to_owned())
    } else if has(&[
        "auth login",
        "not logged",
        "authenticat",
        "401",
        "unauthorized",
        "no token",
        "bad credentials",
    ]) {
        ForgeState::NotAuthenticated(kind, detail)
    } else if has(&[
        "403",
        "forbidden",
        "permission",
        "access denied",
        "could not resolve to a repository",
    ]) {
        ForgeState::NoPermission(kind, detail)
    } else if detail.is_empty() {
        ForgeState::Failed(kind, "exited without output".to_owned())
    } else {
        ForgeState::Failed(kind, detail)
    }
}

fn remote_url(dir: &Path, branch: &BranchStatus, options: &ReviewOptions) -> Option<String> {
    let mut names: Vec<&str> = branch.upstream_remote().into_iter().collect();
    if !names.contains(&"origin") {
        names.push("origin");
    }
    names.into_iter().find_map(|name| {
        git_query(dir, &["remote", "get-url", name], options, 4096)
            .ok()
            .map(|out| out.stdout_text().trim().to_owned())
            .filter(|url| !url.is_empty())
    })
}

fn forge_command(
    kind: ForgeKind,
    program: &Path,
    dir: &Path,
    options: &ReviewOptions,
) -> std::process::Command {
    let mut command = options.tool_command(program);
    command.current_dir(dir).env("NO_COLOR", "1");
    match kind {
        ForgeKind::GitHub => {
            command
                .args(["pr", "view", "--json", GH_FIELDS])
                .env("GH_PROMPT_DISABLED", "1")
                .env("GH_NO_UPDATE_NOTIFIER", "1");
        }
        ForgeKind::GitLab => {
            command
                .args(["mr", "view", "--output", "json"])
                .env("GLAB_CHECK_UPDATE", "false")
                .env("NO_PROMPT", "1");
        }
    }
    command
}

fn interpret(kind: ForgeKind, branch: &str, out: &Captured) -> ForgeState {
    if !out.status.success() {
        return classify_cli_error(kind, branch, &out.stderr);
    }
    let parsed = match kind {
        ForgeKind::GitHub => parse_gh_pr(&out.stdout_text()),
        ForgeKind::GitLab => parse_glab_mr(&out.stdout_text()),
    };
    match parsed {
        Ok(pr) => ForgeState::Ready(pr),
        Err(message) => ForgeState::Failed(kind, message),
    }
}

/// Reads the PR/MR and CI status of the checked-out branch with `gh` or `glab`.
/// Read-only: never pushes or creates anything. Blocking: call off the UI thread.
#[must_use]
pub fn load_forge_state(dir: &Path, branch: &BranchStatus, options: &ReviewOptions) -> ForgeState {
    let Some(url) = remote_url(dir, branch, options) else {
        return ForgeState::NoRemote;
    };
    let Some(host) = remote_host(&url) else {
        return ForgeState::Unsupported(url);
    };
    let Some(kind) = classify_host(&host) else {
        return ForgeState::Unsupported(host);
    };
    let Some(head) = branch.head.as_deref() else {
        return ForgeState::NoBranch;
    };
    let Some(program) = options.find(kind.cli()) else {
        return ForgeState::CliMissing(kind);
    };
    let command = forge_command(kind, &program, dir, options);
    match run_bounded(command, options.forge_timeout, FORGE_MAX_BYTES) {
        Ok(out) => interpret(kind, head, &out),
        Err(RunError::NotFound) => ForgeState::CliMissing(kind),
        Err(RunError::TimedOut(_)) => ForgeState::TimedOut(kind),
        Err(RunError::Failed(message)) => ForgeState::Failed(kind, message),
    }
}

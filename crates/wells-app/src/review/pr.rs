use std::path::Path;

use wells_core::jira::extract_issue_key;

use super::branch::BranchStatus;
use super::exec::{CancelToken, run_cancellable};
use super::forge::{ForgeKind, classify_host, remote_host};
use super::outcome::{OpKind, OpReport, report_failure};
use super::run::{ReviewOptions, git_query};

pub const PR_COMMITS_MAX: usize = 50;
const RECORD: char = '\u{1e}';
const FIELD: char = '\u{1f}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrDraft {
    pub kind: ForgeKind,
    pub title: String,
    pub body: String,
    pub base: Option<String>,
    pub head: String,
}

impl PrDraft {
    #[must_use]
    pub fn noun(&self) -> &'static str {
        match self.kind {
            ForgeKind::GitHub => "pull request",
            ForgeKind::GitLab => "merge request",
        }
    }

    /// `gh pr create` / `glab mr create` arguments (title and body as separate argv entries).
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        let title = self.title.trim().to_owned();
        let body = self.body.trim_end().to_owned();
        let mut args: Vec<String> = match self.kind {
            ForgeKind::GitHub => ["pr", "create", "--title", &title, "--body", &body]
                .map(str::to_owned)
                .to_vec(),
            ForgeKind::GitLab => ["mr", "create", "--title", &title, "--description", &body]
                .map(str::to_owned)
                .to_vec(),
        };
        let (head_flag, base_flag) = match self.kind {
            ForgeKind::GitHub => ("--head", "--base"),
            ForgeKind::GitLab => ("--source-branch", "--target-branch"),
        };
        args.extend([head_flag.to_owned(), self.head.clone()]);
        if let Some(base) = &self.base {
            args.extend([base_flag.to_owned(), base.clone()]);
        }
        if self.kind == ForgeKind::GitLab {
            args.push("--yes".to_owned());
        }
        args
    }

    #[must_use]
    pub fn command_line(&self) -> String {
        let base = self
            .base
            .as_deref()
            .map(|b| format!(" into {b}"))
            .unwrap_or_default();
        format!(
            "{} {} create from {}{base}",
            self.kind.cli(),
            self.verb(),
            self.head
        )
    }

    const fn verb(&self) -> &'static str {
        match self.kind {
            ForgeKind::GitHub => "pr",
            ForgeKind::GitLab => "mr",
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() {
            return Err(format!("Give the {} a title", self.noun()));
        }
        Ok(())
    }
}

/// Prefixes `title` with the Jira key found in `branch` unless the title already has it.
#[must_use]
pub fn prefix_issue_key(title: &str, branch: &str) -> String {
    match extract_issue_key(branch) {
        Some(key) if !title.contains(&key) => format!("{key} {title}"),
        _ => title.to_owned(),
    }
}

fn humanize(branch: &str) -> String {
    let last = branch.rsplit('/').next().unwrap_or(branch);
    let words: String = last
        .chars()
        .map(|c| if c == '-' || c == '_' { ' ' } else { c })
        .collect();
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => branch.to_owned(),
    }
}

/// Title and body prefilled from `(subject, body)` commits, newest first.
#[must_use]
pub fn draft_text(branch: &str, commits: &[(String, String)]) -> (String, String) {
    let title = match commits {
        [(subject, _)] => subject.clone(),
        _ => humanize(branch),
    };
    let body = match commits {
        [] => String::new(),
        [(_, body)] => body.trim().to_owned(),
        many => many
            .iter()
            .rev()
            .map(|(subject, _)| format!("- {subject}"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (prefix_issue_key(&title, branch), body)
}

fn parse_commit_records(raw: &str) -> Vec<(String, String)> {
    raw.split(RECORD)
        .filter_map(|record| {
            let (subject, body) = record.split_once(FIELD)?;
            let subject = subject.trim();
            (!subject.is_empty()).then(|| (subject.to_owned(), body.trim().to_owned()))
        })
        .collect()
}

fn default_base(root: &Path, remote: &str, options: &ReviewOptions) -> Option<String> {
    let reference = format!("refs/remotes/{remote}/HEAD");
    let out = git_query(
        root,
        &["symbolic-ref", "--short", &reference],
        options,
        4096,
    )
    .ok()?;
    let full = out.stdout_text().trim().to_owned();
    full.strip_prefix(&format!("{remote}/")).map(str::to_owned)
}

fn branch_commits(
    root: &Path,
    remote: &str,
    base: Option<&str>,
    options: &ReviewOptions,
) -> Vec<(String, String)> {
    let range = base.map_or_else(|| "HEAD".to_owned(), |b| format!("{remote}/{b}..HEAD"));
    let count = format!("-n{}", if base.is_some() { PR_COMMITS_MAX } else { 1 });
    let args = [
        "log",
        "--no-color",
        "--format=%s%x1f%b%x1e",
        &count,
        &range,
        "--",
    ];
    git_query(root, &args, options, 512 * 1024)
        .map(|out| parse_commit_records(&out.stdout_text()))
        .unwrap_or_default()
}

fn forge_for(root: &Path, remote: &str, options: &ReviewOptions) -> Result<ForgeKind, String> {
    let out = git_query(root, &["remote", "get-url", remote], options, 4096)?;
    let url = out.stdout_text().trim().to_owned();
    let host =
        remote_host(&url).ok_or_else(|| format!("{url} is not a GitHub or GitLab remote"))?;
    classify_host(&host).ok_or_else(|| format!("{host} is not GitHub or GitLab: create it there"))
}

/// Prefills a PR/MR for the pushed branch. Blocking.
pub fn build_pr_draft(
    root: &Path,
    branch: &BranchStatus,
    options: &ReviewOptions,
) -> Result<PrDraft, String> {
    let head = branch
        .head
        .clone()
        .ok_or("Detached HEAD: switch to a branch first")?;
    let remote = branch
        .upstream_remote()
        .ok_or("Push the branch first so the pull request has something to show")?
        .to_owned();
    if branch.ahead > 0 {
        return Err(format!("Push your {} new commit(s) first", branch.ahead));
    }
    let kind = forge_for(root, &remote, options)?;
    if options.find(kind.cli()).is_none() {
        return Err(format!(
            "Install the `{}` CLI and log in to create it from Wells",
            kind.cli()
        ));
    }
    let base = default_base(root, &remote, options).filter(|b| *b != head);
    let commits = branch_commits(root, &remote, base.as_deref(), options);
    let (title, body) = draft_text(&head, &commits);
    Ok(PrDraft {
        kind,
        title,
        body,
        base,
        head,
    })
}

fn created_url(stdout: &str) -> Option<String> {
    stdout
        .split_whitespace()
        .rev()
        .find(|word| word.starts_with("https://"))
        .map(str::to_owned)
}

/// Runs `gh pr create` / `glab mr create` in `root`. Blocking; cancellable.
#[must_use]
pub fn create_pull_request(
    root: &Path,
    draft: &PrDraft,
    options: &ReviewOptions,
    cancel: &CancelToken,
) -> OpReport {
    let cli = draft.kind.cli();
    let Some(program) = options.find(cli) else {
        return report_failure(OpKind::CreatePr, cli, &Err(super::exec::OpError::NotFound));
    };
    let mut command = options.tool_command(&program);
    command
        .current_dir(root)
        .args(draft.args())
        .env("NO_COLOR", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GLAB_CHECK_UPDATE", "false")
        .env("NO_PROMPT", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    let result = run_cancellable(command, None, options.network_timeout, cancel);
    match &result {
        Ok(out) if out.success => {
            let url = created_url(&out.stdout);
            let message = match &url {
                Some(url) => format!("Created {} {url}", draft.noun()),
                None => format!("Created the {}", draft.noun()),
            };
            OpReport::success(message, out.combined())
        }
        _ => report_failure(OpKind::CreatePr, cli, &result),
    }
}

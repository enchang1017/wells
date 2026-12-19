use std::path::Path;
use std::time::Duration;

use super::branches::{create_branch_args, delete_branch_args};
use super::commit::{CommitRequest, commit_args, summary_line};
use super::exec::{CancelToken, run_cancellable};
use super::history_op::HistoryOp;
use super::outcome::{OpKind, OpReport, report_failure};
use super::pr::{PrDraft, create_pull_request};
use super::remote_ops::{PushPreview, fetch_args, pull_args};
use super::run::{ReviewOptions, git_query};
use super::stash::{StashVerb, stash_args, stash_push_args};
use super::status::{Change, ChangeKind};

/// A git operation started from the workbench. Every variant maps to fixed argv; none can
/// force-push or skip hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    Stage(Vec<String>),
    StageAll,
    Unstage(Vec<String>),
    UnstageAll,
    Discard(Vec<Change>),
    ApplyHunk { patch: String, reverse: bool },
    Commit(CommitRequest),
    Switch { args: Vec<String>, label: String },
    CreateBranch { name: String, start: Option<String> },
    DeleteBranch { name: String, force: bool },
    StashPush { message: String },
    Stash { verb: StashVerb, index: usize },
    Fetch,
    Pull,
    Push(PushPreview),
    CreatePr(PrDraft),
    History(HistoryOp),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

impl Step {
    pub(super) fn git(args: Vec<String>) -> Self {
        Self { args, stdin: None }
    }

    fn of(args: &[&str], paths: &[String]) -> Self {
        let mut all: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        all.push("--".to_owned());
        all.extend(paths.iter().cloned());
        Self::git(all)
    }
}

impl GitOp {
    #[must_use]
    pub const fn kind(&self) -> OpKind {
        match self {
            Self::Stage(_) | Self::StageAll => OpKind::Stage,
            Self::ApplyHunk { reverse: false, .. } => OpKind::Stage,
            Self::Unstage(_) | Self::UnstageAll | Self::ApplyHunk { .. } => OpKind::Unstage,
            Self::Discard(_) => OpKind::Discard,
            Self::Commit(_) => OpKind::Commit,
            Self::Switch { .. } => OpKind::Switch,
            Self::CreateBranch { .. } => OpKind::CreateBranch,
            Self::DeleteBranch { .. } => OpKind::DeleteBranch,
            Self::StashPush { .. } | Self::Stash { .. } => OpKind::Stash,
            Self::Fetch => OpKind::Fetch,
            Self::Pull => OpKind::Pull,
            Self::Push(_) => OpKind::Push,
            Self::CreatePr(_) => OpKind::CreatePr,
            Self::History(op) => op.kind(),
        }
    }

    /// Operations that change a remote; they only run after an in-app confirm click.
    #[must_use]
    pub const fn writes_remote(&self) -> bool {
        match self {
            Self::History(op) => op.writes_remote(),
            other => matches!(other, Self::Push(_) | Self::CreatePr(_)),
        }
    }

    /// Operations that lose work or write a remote and therefore need a confirm.
    #[must_use]
    pub const fn needs_confirm(&self) -> bool {
        if let Self::History(op) = self {
            return op.needs_confirm();
        }
        matches!(
            self,
            Self::Discard(_)
                | Self::DeleteBranch { .. }
                | Self::Stash {
                    verb: StashVerb::Drop,
                    ..
                }
                | Self::Push(_)
                | Self::CreatePr(_)
        )
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Stage(paths) => format!("Stage {}", paths_label(paths)),
            Self::StageAll => "Stage all changes".to_owned(),
            Self::Unstage(paths) => format!("Unstage {}", paths_label(paths)),
            Self::UnstageAll => "Unstage all changes".to_owned(),
            Self::Discard(changes) => format!("Discard changes in {}", changes_label(changes)),
            Self::ApplyHunk { reverse: false, .. } => "Stage hunk".to_owned(),
            Self::ApplyHunk { .. } => "Unstage hunk".to_owned(),
            Self::Commit(request) if request.amend => "Amend the last commit".to_owned(),
            Self::Commit(_) => "Commit".to_owned(),
            Self::Switch { label, .. } => format!("Switch to {label}"),
            Self::CreateBranch { name, .. } => format!("Create branch {name}"),
            Self::DeleteBranch { name, force: true } => format!("Force delete branch {name}"),
            Self::DeleteBranch { name, .. } => format!("Delete branch {name}"),
            Self::StashPush { .. } => "Stash changes".to_owned(),
            Self::Stash { verb, index } => format!("Stash {} stash@{{{index}}}", verb.as_str()),
            Self::Fetch => "Fetch".to_owned(),
            Self::Pull => "Pull (fast-forward only)".to_owned(),
            Self::Push(preview) => format!("Push {} to {}", preview.branch, preview.target()),
            Self::CreatePr(draft) => format!("Create {}", draft.noun()),
            Self::History(op) => op.label(),
        }
    }

    #[must_use]
    pub fn timeout(&self, options: &ReviewOptions) -> Duration {
        match self.kind() {
            kind if kind.runs_hooks() => options.commit_timeout,
            kind if kind.is_network() => options.network_timeout,
            _ => options.op_timeout,
        }
    }

    /// The git invocations for this operation (`CreatePr` runs `gh`/`glab` instead).
    #[must_use]
    pub fn steps(&self, has_commits: bool) -> Vec<Step> {
        match self {
            Self::Stage(paths) => vec![Step::of(&["add", "-A"], paths)],
            Self::StageAll => vec![Step::git(vec!["add".into(), "-A".into()])],
            Self::Unstage(paths) => vec![unstage_step(paths, has_commits)],
            Self::UnstageAll => vec![unstage_all_step(has_commits)],
            Self::Discard(changes) => discard_steps(changes),
            Self::ApplyHunk { patch, reverse } => vec![apply_step(patch, *reverse)],
            Self::Commit(request) => {
                let (args, stdin) = commit_args(request);
                vec![Step { args, stdin }]
            }
            Self::Switch { args, .. } => vec![Step::git(args.clone())],
            Self::CreateBranch { name, start } => {
                vec![Step::git(create_branch_args(name, start.as_deref()))]
            }
            Self::DeleteBranch { name, force } => vec![Step::git(delete_branch_args(name, *force))],
            Self::StashPush { message } => vec![Step::git(stash_push_args(message))],
            Self::Stash { verb, index } => vec![Step::git(stash_args(*verb, *index))],
            Self::Fetch => vec![Step::git(fetch_args())],
            Self::Pull => vec![Step::git(pull_args())],
            Self::Push(preview) => vec![Step::git(preview.args())],
            Self::CreatePr(_) => Vec::new(),
            Self::History(op) => op.steps(),
        }
    }
}

fn paths_label(paths: &[String]) -> String {
    match paths {
        [one] => one.clone(),
        many => format!("{} files", many.len()),
    }
}

fn changes_label(changes: &[Change]) -> String {
    match changes {
        [one] => one.path.clone(),
        many => format!("{} files", many.len()),
    }
}

fn unstage_step(paths: &[String], has_commits: bool) -> Step {
    if has_commits {
        Step::of(&["restore", "--staged"], paths)
    } else {
        Step::of(&["rm", "--cached", "-r", "-q"], paths)
    }
}

fn unstage_all_step(has_commits: bool) -> Step {
    if has_commits {
        Step::git(vec!["reset".into(), "-q".into()])
    } else {
        Step::of(&["rm", "--cached", "-r", "-q"], &[".".to_owned()])
    }
}

fn discard_steps(changes: &[Change]) -> Vec<Step> {
    let (untracked, tracked): (Vec<&Change>, Vec<&Change>) = changes
        .iter()
        .partition(|c| c.kind == ChangeKind::Untracked);
    let tracked: Vec<String> = tracked.iter().map(|c| c.path.clone()).collect();
    let untracked: Vec<String> = untracked.iter().map(|c| c.path.clone()).collect();
    let mut steps = Vec::new();
    if !tracked.is_empty() {
        steps.push(Step::of(&["restore", "--worktree"], &tracked));
    }
    if !untracked.is_empty() {
        steps.push(Step::of(&["clean", "-f", "-q"], &untracked));
    }
    steps
}

fn apply_step(patch: &str, reverse: bool) -> Step {
    let mut args: Vec<String> = ["apply", "--cached", "--whitespace=nowarn"]
        .map(str::to_owned)
        .to_vec();
    if reverse {
        args.push("--reverse".to_owned());
    }
    args.push("-".to_owned());
    Step {
        args,
        stdin: Some(patch.to_owned()),
    }
}

fn success_message(root: &Path, op: &GitOp, options: &ReviewOptions) -> String {
    match op {
        GitOp::Commit(request) => {
            let head = git_query(root, &["log", "-1", "--format=%h %s"], options, 4096)
                .map(|out| out.stdout_text().trim().to_owned())
                .unwrap_or_else(|_| summary_line(&request.message).to_owned());
            if request.amend {
                format!("Amended {head}")
            } else {
                format!("Committed {head}")
            }
        }
        GitOp::Push(preview) => format!("Pushed {} to {}", preview.branch, preview.target()),
        other => format!("{} — done", other.label()),
    }
}

/// Runs `op` in the work tree at `root` off the UI thread, honouring `cancel`. Blocking.
#[must_use]
pub fn run_git_op(
    root: &Path,
    op: &GitOp,
    has_commits: bool,
    options: &ReviewOptions,
    cancel: &CancelToken,
) -> OpReport {
    if let GitOp::CreatePr(draft) = op {
        return create_pull_request(root, draft, options, cancel);
    }
    let timeout = op.timeout(options);
    let mut transcript = Vec::new();
    for step in op.steps(has_commits) {
        let mut command = options.write_git_command(root);
        command.args(&step.args);
        let input = step.stdin.map(String::into_bytes);
        let result = run_cancellable(command, input, timeout, cancel);
        match &result {
            Ok(out) if out.success => transcript.push(out.combined()),
            _ => return report_failure(op.kind(), "git", &result),
        }
    }
    let output = transcript
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    OpReport::success(success_message(root, op, options), output)
}

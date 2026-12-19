use std::time::Duration;

use super::exec::{OpError, OpOutput};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Auth,
    NotFastForward,
    Rejected,
    LocalChanges,
    Conflict,
    NotMerged,
    NoUpstream,
    NothingToCommit,
    Identity,
    Hook,
    TimedOut,
    Cancelled,
    Missing,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Stage,
    Unstage,
    Discard,
    Commit,
    Switch,
    CreateBranch,
    DeleteBranch,
    Stash,
    Fetch,
    Pull,
    Push,
    CreatePr,
    Tag,
    PushTag,
    CherryPick,
    Revert,
    Reset,
    Merge,
    Rebase,
    Rename,
    DeleteRemote,
    Sequence,
    Resolve,
}

impl OpKind {
    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Stage => "add",
            Self::Unstage => "restore --staged",
            Self::Discard => "restore",
            Self::Commit => "commit",
            Self::Switch => "switch",
            Self::CreateBranch => "switch -c",
            Self::DeleteBranch => "branch -d",
            Self::Stash => "stash",
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::Push => "push",
            Self::CreatePr => "pr create",
            Self::Tag => "tag",
            Self::PushTag => "push (tag)",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Reset => "reset",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::Rename => "branch -m",
            Self::DeleteRemote => "push --delete",
            Self::Sequence => "continue",
            Self::Resolve => "add",
        }
    }

    #[must_use]
    pub const fn is_network(self) -> bool {
        matches!(
            self,
            Self::Fetch
                | Self::Pull
                | Self::Push
                | Self::CreatePr
                | Self::PushTag
                | Self::DeleteRemote
        )
    }

    /// Operations that may create commits and so run hooks; they get the long deadline.
    #[must_use]
    pub const fn runs_hooks(self) -> bool {
        matches!(
            self,
            Self::Commit
                | Self::CherryPick
                | Self::Revert
                | Self::Merge
                | Self::Rebase
                | Self::Sequence
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpReport {
    pub ok: bool,
    pub kind: Option<FailureKind>,
    pub message: String,
    pub output: String,
}

impl OpReport {
    #[must_use]
    pub fn success(message: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            ok: true,
            kind: None,
            message: message.into(),
            output: output.into(),
        }
    }

    #[must_use]
    pub fn failure(kind: FailureKind, message: impl Into<String>, output: String) -> Self {
        Self {
            ok: false,
            kind: Some(kind),
            message: message.into(),
            output,
        }
    }
}

const AUTH: &[&str] = &[
    "authentication failed",
    "could not read username",
    "could not read password",
    "terminal prompts disabled",
    "permission denied (publickey",
    "host key verification failed",
    "invalid username or password",
    "returned error: 401",
    "returned error: 403",
    "auth login",
    "not logged in",
    "http 401",
];
const NOT_FF: &[&str] = &[
    "not possible to fast-forward",
    "diverging branches can't be fast-forwarded",
    "cannot fast-forward",
];
const REJECTED: &[&str] = &["[rejected]", "non-fast-forward", "failed to push some refs"];
const LOCAL_CHANGES: &[&str] = &[
    "would be overwritten",
    "please commit your changes or stash them",
];
const NOTHING: &[&str] = &[
    "nothing to commit",
    "no changes added to commit",
    "nothing added to commit",
];
const IDENTITY: &[&str] = &["please tell me who you are", "empty ident"];

fn has_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// Classifies a failed git/gh/glab run from its combined output.
#[must_use]
pub fn classify_failure(op: OpKind, output: &str) -> FailureKind {
    let text = output.to_lowercase();
    if op.is_network() && has_any(&text, AUTH) {
        return FailureKind::Auth;
    }
    if op == OpKind::Commit {
        return commit_failure(&text);
    }
    if has_any(&text, NOT_FF) {
        return FailureKind::NotFastForward;
    }
    if matches!(op, OpKind::Push | OpKind::PushTag) && has_any(&text, REJECTED) {
        return FailureKind::Rejected;
    }
    if has_any(&text, LOCAL_CHANGES) {
        return FailureKind::LocalChanges;
    }
    if text.contains("conflict") {
        return FailureKind::Conflict;
    }
    if text.contains("not fully merged") {
        return FailureKind::NotMerged;
    }
    if text.contains("no tracking information") {
        return FailureKind::NoUpstream;
    }
    FailureKind::Failed
}

fn commit_failure(text: &str) -> FailureKind {
    if has_any(text, NOTHING) {
        FailureKind::NothingToCommit
    } else if has_any(text, IDENTITY) {
        FailureKind::Identity
    } else {
        FailureKind::Hook
    }
}

/// The sentence shown above the raw output of a failed operation.
#[must_use]
pub fn explain(kind: FailureKind, op: OpKind, detail: &str) -> String {
    let verb = op.verb();
    match kind {
        FailureKind::Auth if op == OpKind::CreatePr => format!(
            "Not logged in — run `{detail} auth login` in a terminal once, then retry"
        ),
        FailureKind::Auth => format!(
            "Authentication failed — run `git {verb}` in a terminal once so git can store your credentials, then retry"
        ),
        FailureKind::NotFastForward => "Can't fast-forward: the branch and its upstream have diverged. Merge or rebase in a terminal (Wells only pulls with --ff-only)".to_owned(),
        FailureKind::Rejected => "The remote rejected the push because it has commits you don't have. Pull first; Wells never force-pushes".to_owned(),
        FailureKind::LocalChanges => "Your local changes would be overwritten. Commit, stash or discard them first".to_owned(),
        FailureKind::Conflict => format!("git {verb} stopped with conflicts: resolve the files in the banner, then Continue or Abort"),
        FailureKind::NotMerged => "The branch is not fully merged. Force delete (git branch -D) only if you no longer need its commits".to_owned(),
        FailureKind::NoUpstream => "This branch has no upstream: push it first".to_owned(),
        FailureKind::NothingToCommit => "Nothing to commit: stage changes first".to_owned(),
        FailureKind::Identity => "git doesn't know who you are: set user.name and user.email in a terminal".to_owned(),
        FailureKind::Hook => "The commit was rejected — a hook (such as pre-commit) failed. Its output is below".to_owned(),
        FailureKind::TimedOut => format!("git {verb} took longer than {detail} and was stopped"),
        FailureKind::Cancelled => format!("Cancelled: git {verb} was stopped"),
        FailureKind::Missing => format!("{detail} is not installed or not on PATH"),
        FailureKind::Failed => format!("git {verb} failed: {detail}"),
    }
}

fn first_line(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no output")
        .to_owned()
}

fn seconds(after: Duration) -> String {
    if after.as_secs() > 0 {
        format!("{}s", after.as_secs())
    } else {
        format!("{}ms", after.as_millis())
    }
}

/// Turns a finished (or stopped) run into a report; `program` names the missing tool.
#[must_use]
pub fn report_failure(op: OpKind, program: &str, result: &Result<OpOutput, OpError>) -> OpReport {
    match result {
        Ok(output) => {
            let text = output.combined();
            let kind = classify_failure(op, &text);
            let detail = if kind == FailureKind::Auth {
                program.to_owned()
            } else {
                first_line(&text)
            };
            OpReport::failure(kind, explain(kind, op, &detail), text)
        }
        Err(OpError::NotFound) => {
            let kind = FailureKind::Missing;
            OpReport::failure(kind, explain(kind, op, program), String::new())
        }
        Err(OpError::TimedOut(after)) => {
            let kind = FailureKind::TimedOut;
            OpReport::failure(kind, explain(kind, op, &seconds(*after)), String::new())
        }
        Err(OpError::Cancelled) => {
            let kind = FailureKind::Cancelled;
            OpReport::failure(kind, explain(kind, op, ""), String::new())
        }
        Err(OpError::Failed(message)) => {
            let kind = FailureKind::Failed;
            OpReport::failure(kind, explain(kind, op, message), message.clone())
        }
    }
}

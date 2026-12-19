use super::conflict::{InProgress, SequenceVerb};
use super::history_ops::{
    ResetMode, checkout_detached_args, cherry_pick_args, create_tag_args,
    delete_remote_branch_args, delete_tag_args, fetch_all_args, merge_args, pull_rebase_args,
    push_tag_args, rebase_args, rename_branch_args, reset_args, revert_args, undo_commit_args,
    use_side_args,
};
use super::ops::Step;
use super::outcome::OpKind;

/// Graph, branch, tag and conflict operations (ADR-0040). Like [`super::GitOp`], each maps to
/// fixed argv and none can force-push or skip hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryOp {
    CheckoutDetached {
        sha: String,
    },
    CreateTag {
        name: String,
        sha: String,
    },
    DeleteTag {
        name: String,
    },
    PushTag {
        remote: String,
        name: String,
    },
    CherryPick {
        sha: String,
        merge: bool,
    },
    Revert {
        sha: String,
        merge: bool,
    },
    Reset {
        mode: ResetMode,
        sha: String,
    },
    UndoCommit,
    Merge {
        branch: String,
    },
    Rebase {
        onto: String,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    DeleteRemoteBranch {
        remote: String,
        branch: String,
    },
    PullRebase,
    FetchAll,
    Sequence {
        what: InProgress,
        verb: SequenceVerb,
    },
    UseSide {
        path: String,
        theirs: bool,
    },
    MarkResolved(Vec<String>),
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

impl HistoryOp {
    #[must_use]
    pub const fn kind(&self) -> OpKind {
        match self {
            Self::CheckoutDetached { .. } => OpKind::Switch,
            Self::CreateTag { .. } | Self::DeleteTag { .. } => OpKind::Tag,
            Self::PushTag { .. } => OpKind::PushTag,
            Self::CherryPick { .. } => OpKind::CherryPick,
            Self::Revert { .. } => OpKind::Revert,
            Self::Reset { .. } | Self::UndoCommit => OpKind::Reset,
            Self::Merge { .. } => OpKind::Merge,
            Self::Rebase { .. } => OpKind::Rebase,
            Self::RenameBranch { .. } => OpKind::Rename,
            Self::DeleteRemoteBranch { .. } => OpKind::DeleteRemote,
            Self::PullRebase => OpKind::Pull,
            Self::FetchAll => OpKind::Fetch,
            Self::Sequence { .. } => OpKind::Sequence,
            Self::UseSide { .. } | Self::MarkResolved(_) => OpKind::Resolve,
        }
    }

    #[must_use]
    pub const fn writes_remote(&self) -> bool {
        matches!(self, Self::PushTag { .. } | Self::DeleteRemoteBranch { .. })
    }

    #[must_use]
    pub const fn needs_confirm(&self) -> bool {
        matches!(
            self,
            Self::CheckoutDetached { .. }
                | Self::DeleteTag { .. }
                | Self::PushTag { .. }
                | Self::Reset { .. }
                | Self::UndoCommit
                | Self::Rebase { .. }
                | Self::DeleteRemoteBranch { .. }
                | Self::UseSide { .. }
                | Self::Sequence {
                    verb: SequenceVerb::Abort | SequenceVerb::Skip,
                    ..
                }
        )
    }

    /// Operations whose confirm needs a second, explicit click.
    #[must_use]
    pub const fn needs_second_confirm(&self) -> bool {
        matches!(
            self,
            Self::Reset {
                mode: ResetMode::Hard,
                ..
            }
        )
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::CheckoutDetached { sha } => format!("Check out {} (detached HEAD)", short(sha)),
            Self::CreateTag { name, sha } => format!("Create tag {name} at {}", short(sha)),
            Self::DeleteTag { name } => format!("Delete tag {name}"),
            Self::PushTag { remote, name } => format!("Push tag {name} to {remote}"),
            Self::CherryPick { sha, .. } => format!("Cherry-pick {}", short(sha)),
            Self::Revert { sha, .. } => format!("Revert {}", short(sha)),
            Self::Reset { mode, sha } => {
                format!(
                    "Reset the current branch to {} ({})",
                    short(sha),
                    mode.label()
                )
            }
            Self::UndoCommit => "Undo the last commit (keep its changes staged)".to_owned(),
            Self::Merge { branch } => format!("Merge {branch} into the current branch"),
            Self::Rebase { onto } => format!("Rebase the current branch onto {onto}"),
            Self::RenameBranch { old, new } => format!("Rename branch {old} to {new}"),
            Self::DeleteRemoteBranch { remote, branch } => {
                format!("Delete branch {branch} on {remote}")
            }
            Self::PullRebase => "Pull (rebase)".to_owned(),
            Self::FetchAll => "Fetch all remotes".to_owned(),
            Self::Sequence { what, verb } => format!("{} {}", verb.label(), what.command()),
            Self::UseSide { path, theirs } => {
                let side = if *theirs { "theirs" } else { "ours" };
                format!("Use {side} for {path}")
            }
            Self::MarkResolved(paths) => match paths.as_slice() {
                [one] => format!("Mark {one} resolved"),
                many => format!("Mark {} files resolved", many.len()),
            },
        }
    }

    #[must_use]
    pub fn steps(&self) -> Vec<Step> {
        match self {
            Self::UseSide { path, theirs } => vec![
                Step::git(use_side_args(path, *theirs)),
                Step::git(add_args(std::slice::from_ref(path))),
            ],
            Self::MarkResolved(paths) => vec![Step::git(add_args(paths))],
            other => vec![Step::git(other.args())],
        }
    }

    fn args(&self) -> Vec<String> {
        match self {
            Self::CheckoutDetached { sha } => checkout_detached_args(sha),
            Self::CreateTag { name, sha } => create_tag_args(name, sha),
            Self::DeleteTag { name } => delete_tag_args(name),
            Self::PushTag { remote, name } => push_tag_args(remote, name),
            Self::CherryPick { sha, merge } => cherry_pick_args(sha, *merge),
            Self::Revert { sha, merge } => revert_args(sha, *merge),
            Self::Reset { mode, sha } => reset_args(*mode, sha),
            Self::UndoCommit => undo_commit_args(),
            Self::Merge { branch } => merge_args(branch),
            Self::Rebase { onto } => rebase_args(onto),
            Self::RenameBranch { old, new } => rename_branch_args(old, new),
            Self::DeleteRemoteBranch { remote, branch } => {
                delete_remote_branch_args(remote, branch)
            }
            Self::PullRebase => pull_rebase_args(),
            Self::FetchAll => fetch_all_args(),
            Self::Sequence { what, verb } => what.args(*verb),
            Self::UseSide { .. } | Self::MarkResolved(_) => Vec::new(),
        }
    }
}

fn add_args(paths: &[String]) -> Vec<String> {
    let mut args = vec!["add".to_owned(), "--".to_owned()];
    args.extend(paths.iter().cloned());
    args
}

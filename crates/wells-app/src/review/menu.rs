use super::history_op::HistoryOp;
use super::history_ops::ResetMode;
use super::ops::GitOp;
use super::refs::split_remote_ref;
use super::stash::StashVerb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    Commit {
        sha: String,
        merge: bool,
        branch: Option<String>,
    },
    Branch {
        name: String,
        remote: bool,
        current: bool,
    },
    Stash {
        index: usize,
    },
    Tag {
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    CheckoutDetached,
    CreateBranchHere,
    CreateTagHere,
    CherryPick,
    Revert,
    Reset(ResetMode),
    CopySha,
    CopyMessage,
    OpenPr,
    Checkout,
    MergeIntoCurrent,
    RebaseOnto,
    Rename,
    DeleteBranch,
    PushBranch,
    DeleteRemoteBranch,
    Compare,
    StashApply,
    StashPop,
    StashDrop,
    StashShow,
    DeleteTag,
    PushTag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuItem {
    pub action: MenuAction,
    pub label: &'static str,
    pub danger: bool,
}

const fn item(action: MenuAction, label: &'static str) -> MenuItem {
    MenuItem {
        action,
        label,
        danger: false,
    }
}

const fn danger(action: MenuAction, label: &'static str) -> MenuItem {
    MenuItem {
        action,
        label,
        danger: true,
    }
}

const COMMIT_ITEMS: [MenuItem; 11] = [
    item(MenuAction::CheckoutDetached, "Checkout (detached HEAD)…"),
    item(MenuAction::CreateBranchHere, "Create branch here…"),
    item(MenuAction::CreateTagHere, "Create tag here…"),
    item(MenuAction::CherryPick, "Cherry-pick"),
    item(MenuAction::Revert, "Revert"),
    item(
        MenuAction::Reset(ResetMode::Soft),
        "Reset current branch here (soft)…",
    ),
    item(
        MenuAction::Reset(ResetMode::Mixed),
        "Reset current branch here (mixed)…",
    ),
    danger(
        MenuAction::Reset(ResetMode::Hard),
        "Reset current branch here (hard)…",
    ),
    item(MenuAction::CopySha, "Copy sha"),
    item(MenuAction::CopyMessage, "Copy message"),
    item(MenuAction::OpenPr, "Open PR for branch"),
];

fn branch_items(remote: bool, current: bool) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if !current {
        items.extend([
            item(MenuAction::Checkout, "Checkout"),
            item(MenuAction::MergeIntoCurrent, "Merge into current branch"),
            item(MenuAction::RebaseOnto, "Rebase current branch onto this…"),
        ]);
    }
    if remote {
        items.push(danger(MenuAction::DeleteRemoteBranch, "Delete on remote…"));
    } else {
        items.extend([
            item(MenuAction::Rename, "Rename…"),
            item(MenuAction::PushBranch, "Push / set upstream…"),
        ]);
        if !current {
            items.push(danger(MenuAction::DeleteBranch, "Delete…"));
        }
    }
    if !current {
        items.push(item(MenuAction::Compare, "Compare with current branch"));
    }
    items
}

/// The entries of the right-click menu for `target`.
#[must_use]
pub fn menu_items(target: &MenuTarget) -> Vec<MenuItem> {
    match target {
        MenuTarget::Commit { branch, .. } => COMMIT_ITEMS
            .iter()
            .copied()
            .filter(|i| i.action != MenuAction::OpenPr || branch.is_some())
            .collect(),
        MenuTarget::Branch {
            remote, current, ..
        } => branch_items(*remote, *current),
        MenuTarget::Stash { .. } => vec![
            item(MenuAction::StashApply, "Apply"),
            item(MenuAction::StashPop, "Pop"),
            danger(MenuAction::StashDrop, "Drop…"),
            item(MenuAction::StashShow, "Show diff"),
        ],
        MenuTarget::Tag { .. } => vec![
            danger(MenuAction::DeleteTag, "Delete…"),
            item(MenuAction::PushTag, "Push tag…"),
        ],
    }
}

fn history(op: HistoryOp) -> Option<GitOp> {
    Some(GitOp::History(op))
}

fn commit_op(sha: &str, merge: bool, action: MenuAction) -> Option<GitOp> {
    let sha = sha.to_owned();
    match action {
        MenuAction::CheckoutDetached => history(HistoryOp::CheckoutDetached { sha }),
        MenuAction::CherryPick => history(HistoryOp::CherryPick { sha, merge }),
        MenuAction::Revert => history(HistoryOp::Revert { sha, merge }),
        MenuAction::Reset(mode) => history(HistoryOp::Reset { mode, sha }),
        _ => None,
    }
}

fn branch_op(name: &str, remote: bool, action: MenuAction, remotes: &[String]) -> Option<GitOp> {
    let name = name.to_owned();
    match action {
        MenuAction::MergeIntoCurrent => history(HistoryOp::Merge { branch: name }),
        MenuAction::RebaseOnto => history(HistoryOp::Rebase { onto: name }),
        MenuAction::DeleteBranch if !remote => Some(GitOp::DeleteBranch { name, force: false }),
        MenuAction::DeleteRemoteBranch if remote => {
            let (remote, branch) = split_remote_ref(&name, remotes)?;
            history(HistoryOp::DeleteRemoteBranch {
                remote: remote.to_owned(),
                branch: branch.to_owned(),
            })
        }
        _ => None,
    }
}

fn stash_op(index: usize, action: MenuAction) -> Option<GitOp> {
    let verb = match action {
        MenuAction::StashApply => StashVerb::Apply,
        MenuAction::StashPop => StashVerb::Pop,
        MenuAction::StashDrop => StashVerb::Drop,
        _ => return None,
    };
    Some(GitOp::Stash { verb, index })
}

/// The git operation a menu entry runs directly, or `None` when it needs a form, a preview
/// or no git at all (copy, compare, show). `push_remote` is where tags are pushed.
#[must_use]
pub fn menu_op(
    target: &MenuTarget,
    action: MenuAction,
    remotes: &[String],
    push_remote: Option<&str>,
) -> Option<GitOp> {
    match target {
        MenuTarget::Commit { sha, merge, .. } => commit_op(sha, *merge, action),
        MenuTarget::Branch { name, remote, .. } => branch_op(name, *remote, action, remotes),
        MenuTarget::Stash { index } => stash_op(*index, action),
        MenuTarget::Tag { name } => match action {
            MenuAction::DeleteTag => history(HistoryOp::DeleteTag { name: name.clone() }),
            MenuAction::PushTag => history(HistoryOp::PushTag {
                remote: push_remote?.to_owned(),
                name: name.clone(),
            }),
            _ => None,
        },
    }
}

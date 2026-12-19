use super::{
    COMMIT_TIMEOUT, GitOp, HistoryOp, InProgress, MenuAction, MenuTarget, NETWORK_TIMEOUT,
    OP_TIMEOUT, OpKind, PushPreview, ResetMode, ReviewOptions, SequenceVerb, menu_items, menu_op,
    validate_tag_name,
};

const SHA: &str = "0123456789abcdef";

fn commit_target(merge: bool, branch: Option<&str>) -> MenuTarget {
    MenuTarget::Commit {
        sha: SHA.to_owned(),
        merge,
        branch: branch.map(str::to_owned),
    }
}

fn branch(name: &str, remote: bool, current: bool) -> MenuTarget {
    MenuTarget::Branch {
        name: name.to_owned(),
        remote,
        current,
    }
}

fn argv(op: &GitOp) -> Vec<Vec<String>> {
    op.steps(true).into_iter().map(|s| s.args).collect()
}

fn menu_argv(target: &MenuTarget, action: MenuAction) -> Vec<String> {
    let remotes = ["origin".to_owned()];
    let op = menu_op(target, action, &remotes, Some("origin")).expect("runs git");
    argv(&op).concat()
}

fn actions(target: &MenuTarget) -> Vec<MenuAction> {
    menu_items(target).iter().map(|i| i.action).collect()
}

#[test]
fn commit_menu_entries_map_to_fixed_argv() {
    let plain = commit_target(false, None);
    let merge = commit_target(true, None);
    let cases: [(&MenuTarget, MenuAction, &[&str]); 7] = [
        (
            &plain,
            MenuAction::CheckoutDetached,
            &["switch", "--detach"],
        ),
        (&plain, MenuAction::CherryPick, &["cherry-pick"]),
        (&merge, MenuAction::CherryPick, &["cherry-pick", "-m", "1"]),
        (&plain, MenuAction::Revert, &["revert", "--no-edit"]),
        (
            &merge,
            MenuAction::Revert,
            &["revert", "--no-edit", "-m", "1"],
        ),
        (
            &plain,
            MenuAction::Reset(ResetMode::Mixed),
            &["reset", "-q", "--mixed"],
        ),
        (
            &plain,
            MenuAction::Reset(ResetMode::Hard),
            &["reset", "-q", "--hard"],
        ),
    ];
    for (target, action, prefix) in cases {
        let mut expected: Vec<&str> = prefix.to_vec();
        expected.push(SHA);
        assert_eq!(menu_argv(target, action), expected, "{action:?}");
    }
    let local_only = [
        MenuAction::CopySha,
        MenuAction::CopyMessage,
        MenuAction::CreateBranchHere,
        MenuAction::CreateTagHere,
    ];
    for action in local_only {
        assert!(menu_op(&plain, action, &[], None).is_none(), "{action:?}");
    }
}

#[test]
fn commit_menus_mark_danger_and_offer_prs_only_on_the_current_branch() {
    let plain = menu_items(&commit_target(false, None));
    assert!(plain.iter().all(|i| i.action != MenuAction::OpenPr));
    let hard = MenuAction::Reset(ResetMode::Hard);
    assert!(plain.iter().any(|i| i.danger && i.action == hard));
    assert!(plain.iter().filter(|i| i.danger).count() == 1);
    let on_branch = actions(&commit_target(false, Some("main")));
    assert!(on_branch.contains(&MenuAction::OpenPr));
}

#[test]
fn branch_stash_and_tag_menus_map_to_fixed_argv() {
    let local = branch("feat", false, false);
    let remote = branch("origin/feat", true, false);
    let tag = MenuTarget::Tag {
        name: "v1".to_owned(),
    };
    let cases: [(&MenuTarget, MenuAction, &[&str]); 7] = [
        (
            &local,
            MenuAction::MergeIntoCurrent,
            &["merge", "--no-edit", "feat"],
        ),
        (&local, MenuAction::RebaseOnto, &["rebase", "feat"]),
        (
            &local,
            MenuAction::DeleteBranch,
            &["branch", "-d", "--", "feat"],
        ),
        (
            &remote,
            MenuAction::DeleteRemoteBranch,
            &["push", "origin", "--delete", "refs/heads/feat"],
        ),
        (&tag, MenuAction::DeleteTag, &["tag", "-d", "v1"]),
        (
            &tag,
            MenuAction::PushTag,
            &["push", "origin", "refs/tags/v1:refs/tags/v1"],
        ),
        (
            &MenuTarget::Stash { index: 2 },
            MenuAction::StashPop,
            &["stash", "pop", "stash@{2}"],
        ),
    ];
    for (target, action, expected) in cases {
        assert_eq!(menu_argv(target, action), expected, "{action:?}");
    }
    assert!(menu_op(&tag, MenuAction::PushTag, &[], None).is_none());
    let stash = MenuTarget::Stash { index: 2 };
    assert!(menu_op(&stash, MenuAction::StashShow, &[], None).is_none());
}

#[test]
fn branch_menus_depend_on_current_and_remote() {
    let current = actions(&branch("main", false, true));
    assert_eq!(current, [MenuAction::Rename, MenuAction::PushBranch]);
    let remote = actions(&branch("origin/feat", true, false));
    assert!(!remote.contains(&MenuAction::DeleteBranch));
    assert!(remote.contains(&MenuAction::DeleteRemoteBranch));
    let local = actions(&branch("feat", false, false));
    assert!(local.contains(&MenuAction::Compare) && local.contains(&MenuAction::Checkout));
}

fn commit_ops() -> Vec<HistoryOp> {
    let sha = || "abcdef0123".to_owned();
    vec![
        HistoryOp::CheckoutDetached { sha: sha() },
        HistoryOp::CreateTag {
            name: "v1".into(),
            sha: sha(),
        },
        HistoryOp::DeleteTag { name: "v1".into() },
        HistoryOp::PushTag {
            remote: "origin".into(),
            name: "v1".into(),
        },
        HistoryOp::CherryPick {
            sha: sha(),
            merge: false,
        },
        HistoryOp::Revert {
            sha: sha(),
            merge: false,
        },
        HistoryOp::Reset {
            mode: ResetMode::Soft,
            sha: sha(),
        },
        HistoryOp::Reset {
            mode: ResetMode::Hard,
            sha: sha(),
        },
        HistoryOp::UndoCommit,
    ]
}

fn branch_ops() -> Vec<HistoryOp> {
    let path = || "a.txt".to_owned();
    vec![
        HistoryOp::Merge {
            branch: "feat".into(),
        },
        HistoryOp::Rebase {
            onto: "main".into(),
        },
        HistoryOp::RenameBranch {
            old: "a".into(),
            new: "b".into(),
        },
        HistoryOp::DeleteRemoteBranch {
            remote: "origin".into(),
            branch: "feat".into(),
        },
        HistoryOp::PullRebase,
        HistoryOp::FetchAll,
        HistoryOp::Sequence {
            what: InProgress::Merge,
            verb: SequenceVerb::Continue,
        },
        HistoryOp::Sequence {
            what: InProgress::Rebase,
            verb: SequenceVerb::Abort,
        },
        HistoryOp::UseSide {
            path: path(),
            theirs: true,
        },
        HistoryOp::MarkResolved(vec![path()]),
    ]
}

fn every_history_op() -> Vec<HistoryOp> {
    [commit_ops(), branch_ops()].concat()
}

fn labels(filter: fn(&HistoryOp) -> bool) -> Vec<String> {
    every_history_op()
        .iter()
        .filter(|o| filter(o))
        .map(HistoryOp::label)
        .collect()
}

#[test]
fn history_ops_never_force_or_skip_hooks() {
    let banned = [
        "--force",
        "-f",
        "--force-with-lease",
        "--no-verify",
        "--mirror",
    ];
    for op in every_history_op() {
        for args in argv(&GitOp::History(op.clone())) {
            let forced = args
                .iter()
                .any(|a| banned.contains(&a.as_str()) || a.starts_with('+'));
            assert!(!forced, "{op:?}");
        }
    }
}

#[test]
fn destructive_and_remote_history_ops_need_a_confirm() {
    let expected = [
        "Check out abcdef0 (detached HEAD)",
        "Delete tag v1",
        "Push tag v1 to origin",
        "Reset the current branch to abcdef0 (soft)",
        "Reset the current branch to abcdef0 (hard)",
        "Undo the last commit (keep its changes staged)",
        "Rebase the current branch onto main",
        "Delete branch feat on origin",
        "Abort rebase",
        "Use theirs for a.txt",
    ];
    assert_eq!(labels(HistoryOp::needs_confirm), expected);
    assert_eq!(
        labels(HistoryOp::writes_remote),
        ["Push tag v1 to origin", "Delete branch feat on origin"]
    );
    assert_eq!(
        labels(HistoryOp::needs_second_confirm),
        ["Reset the current branch to abcdef0 (hard)"]
    );
}

#[test]
fn history_ops_have_fixed_argv_kinds_and_deadlines() {
    let ops: Vec<GitOp> = every_history_op().into_iter().map(GitOp::History).collect();
    assert_eq!(argv(&ops[8]), [["reset", "-q", "--soft", "HEAD~1"]]);
    assert_eq!(argv(&ops[11]), [["branch", "-m", "a", "b"]]);
    assert_eq!(argv(&ops[13]), [["pull", "--rebase"]]);
    assert_eq!(argv(&ops[14]), [["fetch", "--all"]]);
    assert_eq!(argv(&ops[15]), [["merge", "--continue"]]);
    let use_theirs = [
        vec!["checkout", "--theirs", "--", "a.txt"],
        vec!["add", "--", "a.txt"],
    ];
    assert_eq!(argv(&ops[17]), use_theirs);
    assert_eq!(argv(&ops[18]), [["add", "--", "a.txt"]]);
    let options = ReviewOptions::default();
    assert_eq!(ops[4].timeout(&options), COMMIT_TIMEOUT);
    assert_eq!(ops[15].timeout(&options), COMMIT_TIMEOUT);
    assert_eq!(ops[3].timeout(&options), NETWORK_TIMEOUT);
    assert_eq!(ops[12].timeout(&options), NETWORK_TIMEOUT);
    assert_eq!(ops[2].timeout(&options), OP_TIMEOUT);
    assert_eq!(ops[12].kind(), OpKind::DeleteRemote);
    assert!(validate_tag_name("v1.0").is_ok());
    assert!(validate_tag_name("-x").is_err() && validate_tag_name("a b").is_err());
}

#[test]
fn a_branch_push_preview_pushes_its_own_ref() {
    let preview = PushPreview {
        source: "refs/heads/feat".into(),
        remote: "origin".into(),
        branch: "feat".into(),
        remote_branch: "feat".into(),
        set_upstream: true,
        commits: Vec::new(),
        more: false,
    };
    let expected = [
        "push",
        "--set-upstream",
        "origin",
        "refs/heads/feat:refs/heads/feat",
    ];
    assert_eq!(preview.args(), expected);
}

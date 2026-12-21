use super::*;

fn commit(sha: &str, parents: &[&str]) -> LogCommit {
    LogCommit {
        sha: sha.repeat(8),
        parents: parents.iter().map(|p| p.repeat(8)).collect(),
        author: "a".into(),
        time: 0,
        refs: String::new(),
        subject: sha.into(),
    }
}

#[test]
fn status_v2_z_splits_staged_unstaged_untracked_renamed_and_conflicted() {
    let raw =
        b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +1 -0\0\
1 M. N... 100644 100644 100644 aaa bbb src/staged only.rs\0\
1 MM N... 100644 100644 100644 aaa bbb both.rs\0\
1 .D N... 100644 100644 000000 aaa aaa gone.rs\0\
2 R. N... 100644 100644 100644 aaa aaa R100 new name.rs\0old name.rs\0\
u UU N... 100644 100644 100644 100644 a b c clash.rs\0\
? fresh file.txt\0! ignored.log\0";
    let status = parse_status_v2_z(raw, 100, true);
    assert_eq!(status.branch.head.as_deref(), Some("main"));
    assert_eq!(status.branch.ahead, 1);
    assert!(status.branch.dirty);
    let staged: Vec<String> = status.staged.iter().map(Change::label).collect();
    assert_eq!(
        staged,
        ["src/staged only.rs", "both.rs", "old name.rs → new name.rs"]
    );
    assert_eq!(status.staged[2].kind, ChangeKind::Renamed);
    assert_eq!(status.staged[2].paths(), ["old name.rs", "new name.rs"]);
    let unstaged: Vec<(char, &str)> = status
        .unstaged
        .iter()
        .map(|c| (c.kind.letter(), c.path.as_str()))
        .collect();
    assert_eq!(
        unstaged,
        [('M', "both.rs"), ('D', "gone.rs"), ('U', "fresh file.txt")]
    );
    assert_eq!(status.conflicted[0].path, "clash.rs");
    assert_eq!((status.total, status.hidden()), (6, 0));

    let capped = parse_status_v2_z(raw, 2, false);
    assert_eq!(capped.staged.len() + capped.unstaged.len(), 2);
    assert!(capped.hidden() > 0 && !capped.complete);
    let clean = parse_status_v2_z(b"# branch.oid (initial)\0# branch.head main\0", 10, true);
    assert!(clean.is_clean() && !clean.branch.has_commits && !clean.branch.dirty);
}

const TWO_HUNKS: &str = "diff --git a/f.txt b/f.txt\nindex 1..2 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n three\n@@ -10,2 +10,3 @@\n ten\n eleven\n+twelve\n\\ No newline at end of file\n";

#[test]
fn hunk_patches_keep_the_header_and_exactly_one_hunk() {
    let file = parse_patch(TWO_HUNKS.as_bytes(), "f.txt", true, 100);
    assert_eq!(file.hunks.len(), 2);
    assert_eq!((file.hunks[0].added, file.hunks[0].removed), (1, 1));
    assert!(file.can_stage_hunks());
    let second = file.hunk_patch(1).expect("hunk");
    assert!(second.starts_with(
        "diff --git a/f.txt b/f.txt\nindex 1..2 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -10,2"
    ));
    assert!(second.ends_with("+twelve\n\\ No newline at end of file\n"));
    assert!(!second.contains("ONE"));
    assert!(file.hunk_patch(2).is_none());

    let crlf = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\r\n+b\r\n";
    let kept = parse_patch(crlf.as_bytes(), "x", true, 100);
    assert_eq!(kept.hunk_patch(0).expect("crlf"), crlf);

    let capped = parse_patch(TWO_HUNKS.as_bytes(), "f.txt", true, 5);
    assert_eq!((capped.hunks.len(), capped.hidden_hunks), (1, 1));
    assert!(capped.can_stage_hunks());
}

#[test]
fn hunks_are_not_offered_for_new_binary_capped_or_non_utf8_diffs() {
    let new_file =
        "diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+x\n";
    assert!(!parse_patch(new_file.as_bytes(), "n", true, 100).can_stage_hunks());
    let binary = "diff --git a/i b/i\nindex 1..2\nBinary files a/i and b/i differ\n";
    let parsed = parse_patch(binary.as_bytes(), "i", true, 100);
    assert!(parsed.binary && !parsed.can_stage_hunks() && !parsed.is_empty());
    assert!(!parse_patch(TWO_HUNKS.as_bytes(), "f.txt", false, 100).can_stage_hunks());
    let mut latin = TWO_HUNKS.as_bytes().to_vec();
    latin.extend_from_slice(b" \xe9\n");
    assert!(!parse_patch(&latin, "f.txt", true, 100).can_stage_hunks());
    let two_files = format!("{TWO_HUNKS}diff --git a/g b/g\n");
    assert!(!parse_patch(two_files.as_bytes(), "f.txt", true, 100).can_stage_hunks());
    assert!(parse_patch(b"", "e", true, 100).is_empty());
}

#[test]
fn patch_args_pin_prefixes_and_disable_external_diff() {
    let unstaged = patch_args(&PatchSource::Unstaged, "a b.rs");
    assert_eq!(unstaged[0], "diff");
    assert!(unstaged.contains(&"--src-prefix=a/".to_owned()));
    assert!(unstaged.contains(&"--no-ext-diff".to_owned()));
    assert_eq!(unstaged.last().map(String::as_str), Some("a b.rs"));
    assert!(patch_args(&PatchSource::Staged, "x").contains(&"--cached".to_owned()));
    let untracked = patch_args(&PatchSource::Untracked, "n");
    assert!(untracked.ends_with(&["--".into(), "/dev/null".into(), "n".into()]));
    assert!(!untracked.contains(&"--no-relative".to_owned()));
    let shown = patch_args(&PatchSource::Commit("abc".into()), "x");
    assert_eq!(
        &shown[..4],
        ["show", "--format=", "--diff-merges=first-parent", "abc"]
    );
}

#[test]
fn graph_lanes_follow_log_commits_without_a_lane_cap() {
    let merged = [
        commit("m", &["b", "x"]),
        commit("x", &["a"]),
        commit("b", &["a"]),
        commit("a", &[]),
    ];
    let graph = layout_graph(
        merged
            .iter()
            .map(|c| (c.sha.as_str(), c.parents.as_slice())),
        false,
    );
    let lanes: Vec<usize> = graph.rows.iter().map(|r| r.lane).collect();
    assert_eq!(lanes, [0, 1, 0, 0]);
    assert!(graph.rows[0].merge && !graph.rows[1].merge);
}

#[test]
fn log_records_parse_parents_time_and_refs() {
    let raw = format!(
        "{}\u{1f}{} {}\u{1f}Ann\u{1f}1700000000\u{1f}HEAD -> main\u{1f}Merge x\nbad\n",
        "a".repeat(40),
        "b".repeat(40),
        "c".repeat(40)
    );
    let log = parse_log(&raw);
    assert_eq!(log.len(), 1);
    assert_eq!((log[0].short(), log[0].parents.len()), ("aaaaaaa", 2));
    assert_eq!(
        (log[0].time, log[0].refs.as_str()),
        (1_700_000_000, "HEAD -> main")
    );
    let files = parse_name_status_z(b"M\0a.rs\0R100\0old.rs\0new.rs\0D\0gone\0A\0n\0");
    let labels: Vec<String> = files.iter().map(Change::label).collect();
    assert_eq!(labels, ["a.rs", "old.rs → new.rs", "gone", "n"]);
    assert_eq!(files[2].kind, ChangeKind::Deleted);
}

#[test]
fn branch_refs_skip_remote_head_and_tags_and_track_remotes() {
    let refs = parse_branch_refs(
        "refs/remotes/origin/HEAD\u{1f}origin\u{1f}a\u{1f}\u{1f} \u{1f}\u{1f}x\n\
refs/remotes/origin/feat\u{1f}origin/feat\u{1f}b1\u{1f}\u{1f} \u{1f}\u{1f}feat work\n\
refs/heads/main\u{1f}main\u{1f}c1\u{1f}origin/main\u{1f}*\u{1f}ahead 1\u{1f}tip\n\
refs/tags/v1\u{1f}v1\u{1f}d\u{1f}\u{1f} \u{1f}\u{1f}t\n",
        10,
    );
    assert_eq!(refs.len(), 2);
    let main = &refs[0];
    assert!(main.current && !main.remote && main.upstream.as_deref() == Some("origin/main"));
    assert_eq!((refs[1].local_name(), refs[1].track.as_str()), ("feat", ""));
    assert_eq!(
        switch_args(&refs[1], &refs),
        ["switch", "--track", "origin/feat"]
    );
    assert_eq!(switch_args(&refs[0], &refs), ["switch", "main"]);
}

#[test]
fn stash_lists_and_arguments_parse() {
    let stashes = parse_stash_list("stash@{0}\u{1f}On main: wip\nstash@{1}\u{1f}WIP on x\nnope\n");
    assert_eq!(stashes.len(), 2);
    assert_eq!(
        (stashes[1].index, stashes[1].message.as_str()),
        (1, "WIP on x")
    );
    assert_eq!(stash_args(StashVerb::Pop, 1), ["stash", "pop", "stash@{1}"]);
    assert_eq!(
        stash_push_args(" "),
        ["stash", "push", "--include-untracked"]
    );
    assert_eq!(
        stash_push_args("wip").last().map(String::as_str),
        Some("wip")
    );
}

#[test]
fn branch_names_are_validated_before_git_sees_them() {
    for good in ["feat/x", "AB-12-login", "v1.2", "a_b"] {
        assert_eq!(
            validate_branch_name(&format!(" {good} ")),
            Ok(good.to_owned())
        );
    }
    for bad in [
        "", "-x", "a..b", "a b", "a~1", "x.lock", "a/", "/a", "@", "a@{1}", "a:b", ".x", "a//b",
    ] {
        assert!(validate_branch_name(bad).is_err(), "{bad}");
    }
    assert_eq!(
        create_branch_args("n", Some("abc")),
        ["switch", "-c", "n", "abc"]
    );
    assert_eq!(delete_branch_args("n", false), ["branch", "-d", "--", "n"]);
    assert_eq!(delete_branch_args("n", true), ["branch", "-D", "--", "n"]);
}

#[test]
fn commit_messages_are_normalized_validated_and_sent_on_stdin() {
    assert_eq!(
        normalize_message("\n\nSummary  \r\n\r\nBody\t\n\n"),
        "Summary\n\nBody"
    );
    let request = CommitRequest {
        message: "Fix it\n\n- detail".into(),
        amend: false,
    };
    assert_eq!(validate_commit(&request, true), Ok(()));
    assert!(
        validate_commit(&request, false)
            .unwrap_err()
            .contains("Nothing is staged")
    );
    let empty = CommitRequest::default();
    assert!(
        validate_commit(&empty, true)
            .unwrap_err()
            .contains("commit message")
    );
    let (args, stdin) = commit_args(&request);
    assert_eq!(args, ["commit", "-F", "-"]);
    assert_eq!(stdin.as_deref(), Some("Fix it\n\n- detail\n"));
    let amend = CommitRequest {
        message: String::new(),
        amend: true,
    };
    assert_eq!(validate_commit(&amend, false), Ok(()));
    assert_eq!(
        commit_args(&amend),
        (
            vec!["commit".into(), "--amend".into(), "--no-edit".into()],
            None
        )
    );
    assert_eq!(summary_line("\n  Title \nbody"), "Title");
    assert!(summary_hint(&"x".repeat(80)).is_some() && summary_hint("short").is_none());
}

#[test]
fn push_preview_picks_a_remote_and_never_forces() {
    let remotes = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert!(
        choose_push_remote(&[], None, None)
            .unwrap_err()
            .contains("No git remote")
    );
    assert_eq!(
        choose_push_remote(&remotes(&["up"]), None, None),
        Ok("up".into())
    );
    assert_eq!(
        choose_push_remote(&remotes(&["a", "origin"]), None, None),
        Ok("origin".into())
    );
    assert_eq!(
        choose_push_remote(&remotes(&["a", "b"]), None, Some("b")),
        Ok("b".into())
    );
    assert!(choose_push_remote(&remotes(&["a", "b"]), None, None).is_err());
    let preview = PushPreview {
        source: "HEAD".into(),
        remote: "origin".into(),
        branch: "feat".into(),
        remote_branch: "feat".into(),
        set_upstream: true,
        commits: vec!["abc one".into()],
        more: false,
    };
    assert_eq!(
        preview.args(),
        ["push", "--set-upstream", "origin", "HEAD:refs/heads/feat"]
    );
    assert_eq!(preview.target(), "origin/feat");
    assert_eq!(pull_args(), ["pull", "--ff-only", "--no-rebase"]);
}

fn main_preview() -> PushPreview {
    PushPreview {
        source: "HEAD".into(),
        remote: "origin".into(),
        branch: "main".into(),
        remote_branch: "main".into(),
        set_upstream: false,
        commits: Vec::new(),
        more: false,
    }
}

fn every_op() -> Vec<GitOp> {
    vec![
        GitOp::Stage(vec!["a".into()]),
        GitOp::StageAll,
        GitOp::Unstage(vec!["a".into()]),
        GitOp::UnstageAll,
        GitOp::Discard(vec![
            Change::new(ChangeKind::Modified, "a"),
            Change::new(ChangeKind::Untracked, "n"),
        ]),
        GitOp::ApplyHunk {
            patch: "p".into(),
            reverse: true,
        },
        GitOp::Commit(CommitRequest {
            message: "m".into(),
            amend: true,
        }),
        GitOp::Switch {
            args: vec!["switch".into(), "x".into()],
            label: "x".into(),
        },
        GitOp::CreateBranch {
            name: "n".into(),
            start: None,
        },
        GitOp::DeleteBranch {
            name: "n".into(),
            force: false,
        },
        GitOp::StashPush {
            message: String::new(),
        },
        GitOp::Stash {
            verb: StashVerb::Drop,
            index: 0,
        },
        GitOp::Fetch,
        GitOp::Pull,
        GitOp::Push(main_preview()),
    ]
}

const BANNED: [&str; 6] = [
    "--force",
    "--force-with-lease",
    "--no-verify",
    "-n",
    "+HEAD",
    "--mirror",
];

#[test]
fn no_operation_can_force_push_or_skip_hooks() {
    for op in every_op() {
        let steps = [op.steps(true), op.steps(false)].concat();
        for args in steps.iter().map(|s| &s.args) {
            let banned = args
                .iter()
                .any(|a| BANNED.contains(&a.as_str()) || a.starts_with('+'));
            assert!(!banned, "{op:?}");
            let push_flags = args.iter().any(|a| a == "-f" || a == "--delete");
            assert!(op.kind() != OpKind::Push || !push_flags, "{op:?}");
        }
    }
    let ops = every_op();
    let confirm: Vec<String> = ops
        .iter()
        .filter(|o| o.needs_confirm())
        .map(GitOp::label)
        .collect();
    let expected = [
        "Discard changes in 2 files",
        "Delete branch n",
        "Stash drop stash@{0}",
        "Push main to origin/main",
    ];
    assert_eq!(confirm, expected);
    assert!(ops.iter().filter(|o| o.writes_remote()).count() == 1);
}

#[test]
fn operations_map_to_fixed_git_arguments_and_timeouts() {
    let ops = every_op();
    let discard = &ops[4].steps(true);
    assert_eq!(discard[0].args, ["restore", "--worktree", "--", "a"]);
    assert_eq!(discard[1].args, ["clean", "-f", "-q", "--", "n"]);
    assert_eq!(
        ops[2].steps(false)[0].args,
        ["rm", "--cached", "-r", "-q", "--", "a"]
    );
    assert_eq!(ops[3].steps(true)[0].args, ["reset", "-q"]);
    let apply = ["apply", "--cached", "--whitespace=nowarn", "--reverse", "-"];
    assert_eq!(ops[5].steps(true)[0].args, apply);
    assert_eq!(ops[5].kind(), OpKind::Unstage);
    let options = ReviewOptions::default();
    assert_eq!(ops[6].timeout(&options), COMMIT_TIMEOUT);
    assert_eq!(ops[13].timeout(&options), NETWORK_TIMEOUT);
    assert_eq!(ops[0].timeout(&options), OP_TIMEOUT);
}

const FAILURES: [(OpKind, &str, FailureKind); 15] = [
    (
        OpKind::Push,
        "fatal: Authentication failed for 'https://x/'",
        FailureKind::Auth,
    ),
    (
        OpKind::Fetch,
        "fatal: could not read Username for 'https://x': terminal prompts disabled",
        FailureKind::Auth,
    ),
    (
        OpKind::Push,
        "git@x: Permission denied (publickey).",
        FailureKind::Auth,
    ),
    (
        OpKind::Pull,
        "fatal: Not possible to fast-forward, aborting.",
        FailureKind::NotFastForward,
    ),
    (
        OpKind::Push,
        " ! [rejected]        main -> main (fetch first)",
        FailureKind::Rejected,
    ),
    (
        OpKind::Switch,
        "error: Your local changes to the following files would be overwritten by checkout:",
        FailureKind::LocalChanges,
    ),
    (
        OpKind::Stash,
        "CONFLICT (content): Merge conflict in a.txt",
        FailureKind::Conflict,
    ),
    (
        OpKind::DeleteBranch,
        "error: the branch 'x' is not fully merged",
        FailureKind::NotMerged,
    ),
    (
        OpKind::Pull,
        "There is no tracking information for the current branch.",
        FailureKind::NoUpstream,
    ),
    (
        OpKind::Commit,
        "nothing to commit, working tree clean",
        FailureKind::NothingToCommit,
    ),
    (
        OpKind::Commit,
        "Author identity unknown\n*** Please tell me who you are.",
        FailureKind::Identity,
    ),
    (
        OpKind::Commit,
        "lint: 3 errors (merge conflict markers)",
        FailureKind::Hook,
    ),
    (
        OpKind::CreatePr,
        "To get started with GitHub CLI, please run:  gh auth login",
        FailureKind::Auth,
    ),
    (
        OpKind::Switch,
        "fatal: invalid reference: nope",
        FailureKind::Failed,
    ),
    (OpKind::Commit, "Authentication failed", FailureKind::Hook),
];

#[test]
fn failures_are_classified_from_git_and_cli_output() {
    for (op, output, expected) in FAILURES {
        assert_eq!(classify_failure(op, output), expected, "{output}");
    }
}

#[test]
fn failures_are_explained_with_a_next_step() {
    let push_auth = explain(FailureKind::Auth, OpKind::Push, "git");
    assert!(push_auth.contains("run `git push` in a terminal"));
    assert!(explain(FailureKind::Auth, OpKind::CreatePr, "gh").contains("gh auth login"));
    assert!(explain(FailureKind::NotFastForward, OpKind::Pull, "").contains("--ff-only"));
    assert!(explain(FailureKind::Rejected, OpKind::Push, "").contains("never force-pushes"));
    let after = std::time::Duration::from_millis(300);
    let timed = report_failure(OpKind::Commit, "git", &Err(OpError::TimedOut(after)));
    assert_eq!(timed.kind, Some(FailureKind::TimedOut));
    assert!(timed.message.contains("300ms"), "{}", timed.message);
    let cancelled = report_failure(OpKind::Push, "git", &Err(OpError::Cancelled));
    assert!(!cancelled.ok && cancelled.message.starts_with("Cancelled"));
    let missing = report_failure(OpKind::CreatePr, "glab", &Err(OpError::NotFound));
    assert!(missing.message.contains("glab is not installed"));
}

#[test]
fn pr_drafts_prefill_from_commits_and_prefix_the_jira_key() {
    let one = [("Add login".to_owned(), "Body text".to_owned())];
    let expected = ("AB-12 Add login".to_owned(), "Body text".to_owned());
    assert_eq!(draft_text("feat/AB-12-login", &one), expected);
    let many = [
        ("Second".to_owned(), String::new()),
        ("First".to_owned(), String::new()),
    ];
    let (title, body) = draft_text("fix/tidy-up_things", &many);
    assert_eq!(title, "Tidy up things");
    assert_eq!(body, "- First\n- Second");
    assert_eq!(prefix_issue_key("AB-12: done", "AB-12-x"), "AB-12: done");
    assert_eq!(prefix_issue_key("t", "main"), "t");
}

#[test]
fn pr_drafts_become_gh_or_glab_arguments() {
    let draft = PrDraft {
        kind: ForgeKind::GitLab,
        title: " T ".into(),
        body: "B\n".into(),
        base: Some("main".into()),
        head: "feat".into(),
    };
    let glab = [
        "mr",
        "create",
        "--title",
        "T",
        "--description",
        "B",
        "--source-branch",
        "feat",
        "--target-branch",
        "main",
        "--yes",
    ];
    assert_eq!(draft.args(), glab);
    let gh = PrDraft {
        kind: ForgeKind::GitHub,
        base: None,
        ..draft.clone()
    };
    let gh_args = [
        "pr", "create", "--title", "T", "--body", "B", "--head", "feat",
    ];
    assert_eq!(gh.args(), gh_args);
    assert_eq!(gh.command_line(), "gh pr create from feat");
    let untitled = PrDraft {
        title: " ".into(),
        ..gh
    };
    assert!(untitled.validate().is_err());
}

#[test]
fn not_a_repo_errors_are_told_apart_from_other_git_failures() {
    for err in [
        "fatal: not a git repository (or any of the parent directories): .git",
        "fatal: not a git repository: /x/.git",
        "/x/.git is not inside a work tree",
    ] {
        assert!(is_not_a_repo_error(err), "{err}");
    }
    for err in [
        "fatal: detected dubious ownership in repository at '/x'",
        "git is not installed or not on PATH",
        "/x is not a folder",
        "git rev-parse took longer than 10s",
    ] {
        assert!(!is_not_a_repo_error(err), "{err}");
    }
}

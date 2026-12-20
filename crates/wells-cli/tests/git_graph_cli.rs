use std::fs;
use std::path::{Path, PathBuf};

use wells_app::review::{
    CancelToken, FailureKind, GitOp, HistoryOp, InProgress, LogScope, OpReport, PatchSource,
    RefKind, ResetMode, ReviewOptions, SequenceVerb, build_branch_push_preview, layout_graph,
    load_branch_status, load_commit_detail, load_compare_files, load_in_progress, load_log,
    load_patch, load_stashes, load_tags, parse_decorations, run_git_op,
};
use wells_test_harness::TestSandbox;

struct Repos<'a> {
    sandbox: &'a TestSandbox,
    bin: PathBuf,
}

impl<'a> Repos<'a> {
    fn new(sandbox: &'a TestSandbox) -> Self {
        let bin = sandbox.root_dir().join("fake-bin");
        fs::create_dir_all(&bin).expect("bin");
        Self { sandbox, bin }
    }

    fn options(&self) -> ReviewOptions {
        ReviewOptions {
            search_path: format!("{}:/usr/bin:/bin", self.bin.display()),
            env: self.sandbox.isolated_git_env().expect("git env"),
            ..ReviewOptions::default()
        }
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.raw(dir, args);
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn raw(&self, dir: &Path, args: &[&str]) -> std::process::Output {
        self.sandbox
            .git_command(dir)
            .expect("git command")
            .args(args)
            .output()
            .expect("git")
    }

    fn init(&self, name: &str) -> PathBuf {
        let repo = self.sandbox.root_dir().join(name);
        fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        repo
    }

    fn commit(&self, repo: &Path, file: &str, body: &str, message: &str) {
        fs::write(repo.join(file), body).expect("write");
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", message]);
    }

    fn bare(&self, name: &str) -> PathBuf {
        let remote = self.sandbox.root_dir().join(name);
        fs::create_dir_all(&remote).expect("remote");
        self.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        remote
    }

    fn run(&self, repo: &Path, op: GitOp) -> OpReport {
        let options = self.options();
        let has_commits = load_branch_status(repo, &options).is_ok_and(|b| b.has_commits);
        run_git_op(repo, &op, has_commits, &options, &CancelToken::default())
    }

    fn history(&self, repo: &Path, op: HistoryOp) -> OpReport {
        self.run(repo, GitOp::History(op))
    }

    fn ok(&self, repo: &Path, op: HistoryOp) {
        let report = self.history(repo, op);
        assert!(report.ok, "{report:?}");
    }

    fn head(&self, repo: &Path) -> String {
        self.git(repo, &["rev-parse", "HEAD"])
    }

    fn sha(&self, repo: &Path, rev: &str) -> String {
        self.git(repo, &["rev-parse", rev])
    }
}

fn diverged(repos: &Repos<'_>, name: &str) -> PathBuf {
    let repo = repos.init(name);
    repos.commit(&repo, "a.txt", "base\n", "base");
    repos.git(&repo, &["switch", "-q", "-c", "theirs"]);
    repos.commit(&repo, "a.txt", "theirs\n", "their change");
    repos.git(&repo, &["switch", "-q", "main"]);
    repos.commit(&repo, "a.txt", "ours\n", "our change");
    repo
}

#[test]
fn a_merge_conflict_resolves_with_a_side_and_continues() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = diverged(&repos, "merge");
    let options = repos.options();
    assert_eq!(load_in_progress(&repo, &options), None);
    let merge = repos.history(
        &repo,
        HistoryOp::Merge {
            branch: "theirs".into(),
        },
    );
    assert_eq!(merge.kind, Some(FailureKind::Conflict), "{merge:?}");
    assert_eq!(load_in_progress(&repo, &options), Some(InProgress::Merge));
    repos.ok(
        &repo,
        HistoryOp::UseSide {
            path: "a.txt".into(),
            theirs: true,
        },
    );
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("a"),
        "theirs\n"
    );
    let unmerged = repos.git(&repo, &["diff", "--name-only", "--diff-filter=U"]);
    assert!(
        unmerged.is_empty(),
        "using a side stages the file: {unmerged}"
    );
    repos.ok(&repo, HistoryOp::MarkResolved(vec!["a.txt".into()]));
    repos.ok(
        &repo,
        HistoryOp::Sequence {
            what: InProgress::Merge,
            verb: SequenceVerb::Continue,
        },
    );
    assert_eq!(load_in_progress(&repo, &options), None);
    let parents = repos.git(&repo, &["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2, "a merge commit was made");
}

#[test]
fn a_rebase_conflict_is_detected_and_aborted_back_to_the_start() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = diverged(&repos, "rebase");
    let before = repos.head(&repo);
    let rebase = repos.history(
        &repo,
        HistoryOp::Rebase {
            onto: "theirs".into(),
        },
    );
    assert!(!rebase.ok, "{rebase:?}");
    let options = repos.options();
    assert_eq!(load_in_progress(&repo, &options), Some(InProgress::Rebase));
    repos.ok(
        &repo,
        HistoryOp::Sequence {
            what: InProgress::Rebase,
            verb: SequenceVerb::Abort,
        },
    );
    assert_eq!(load_in_progress(&repo, &options), None);
    assert_eq!(repos.head(&repo), before);
    assert_eq!(repos.git(&repo, &["branch", "--show-current"]), "main");
}

#[test]
fn cherry_pick_applies_a_commit_and_a_conflicting_one_can_be_skipped() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = diverged(&repos, "pick");
    repos.git(&repo, &["switch", "-q", "theirs"]);
    repos.commit(&repo, "extra.txt", "x\n", "extra file");
    repos.git(&repo, &["switch", "-q", "main"]);
    let extra = repos.sha(&repo, "theirs");
    repos.ok(
        &repo,
        HistoryOp::CherryPick {
            sha: extra,
            merge: false,
        },
    );
    assert_eq!(
        repos.git(&repo, &["log", "-1", "--format=%s"]),
        "extra file"
    );
    let clash = repos.sha(&repo, "theirs~1");
    let pick = repos.history(
        &repo,
        HistoryOp::CherryPick {
            sha: clash,
            merge: false,
        },
    );
    assert_eq!(pick.kind, Some(FailureKind::Conflict), "{pick:?}");
    let options = repos.options();
    assert_eq!(
        load_in_progress(&repo, &options),
        Some(InProgress::CherryPick)
    );
    repos.ok(
        &repo,
        HistoryOp::Sequence {
            what: InProgress::CherryPick,
            verb: SequenceVerb::Skip,
        },
    );
    assert_eq!(load_in_progress(&repo, &options), None);
    assert_eq!(
        repos.git(&repo, &["log", "-1", "--format=%s"]),
        "extra file"
    );
}

#[test]
fn revert_undoes_plain_and_merge_commits() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("revert");
    repos.commit(&repo, "a.txt", "1\n", "one");
    repos.commit(&repo, "b.txt", "2\n", "two");
    let two = repos.head(&repo);
    repos.ok(
        &repo,
        HistoryOp::Revert {
            sha: two,
            merge: false,
        },
    );
    assert!(!repo.join("b.txt").exists());
    repos.git(&repo, &["switch", "-q", "-c", "side"]);
    repos.commit(&repo, "s.txt", "s\n", "side");
    repos.git(&repo, &["switch", "-q", "main"]);
    repos.git(
        &repo,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    let merge = repos.head(&repo);
    repos.ok(
        &repo,
        HistoryOp::Revert {
            sha: merge,
            merge: true,
        },
    );
    assert!(
        !repo.join("s.txt").exists(),
        "the merge is reverted against its first parent"
    );
}

#[test]
fn reset_soft_mixed_and_hard_move_the_branch_and_undo_keeps_changes_staged() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("reset");
    repos.commit(&repo, "a.txt", "1\n", "one");
    let one = repos.head(&repo);
    repos.commit(&repo, "a.txt", "2\n", "two");
    repos.ok(&repo, HistoryOp::UndoCommit);
    assert_eq!(repos.head(&repo), one);
    assert_eq!(
        repos.git(&repo, &["diff", "--cached", "--name-only"]),
        "a.txt"
    );
    repos.git(&repo, &["commit", "-q", "-m", "two again"]);
    repos.ok(
        &repo,
        HistoryOp::Reset {
            mode: ResetMode::Soft,
            sha: one.clone(),
        },
    );
    assert_eq!(
        repos.git(&repo, &["diff", "--cached", "--name-only"]),
        "a.txt"
    );
    repos.git(&repo, &["commit", "-q", "-m", "two once more"]);
    repos.ok(
        &repo,
        HistoryOp::Reset {
            mode: ResetMode::Mixed,
            sha: one.clone(),
        },
    );
    assert!(
        repos
            .git(&repo, &["diff", "--cached", "--name-only"])
            .is_empty()
    );
    assert_eq!(repos.git(&repo, &["diff", "--name-only"]), "a.txt");
    repos.ok(
        &repo,
        HistoryOp::Reset {
            mode: ResetMode::Hard,
            sha: one.clone(),
        },
    );
    assert_eq!(fs::read_to_string(repo.join("a.txt")).expect("a"), "1\n");
    assert_eq!(repos.head(&repo), one);
}

#[test]
fn tags_are_created_pushed_to_a_bare_origin_and_deleted() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let remote = repos.bare("tags.git");
    let repo = repos.init("tags");
    repos.commit(&repo, "a.txt", "1\n", "one");
    repos.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    let head = repos.head(&repo);
    repos.ok(
        &repo,
        HistoryOp::CreateTag {
            name: "v1.0".into(),
            sha: head.clone(),
        },
    );
    let options = repos.options();
    let tags = load_tags(&repo, &options).expect("tags");
    assert_eq!(
        (tags[0].name.as_str(), tags[0].sha.as_str()),
        ("v1.0", head.as_str())
    );
    repos.ok(
        &repo,
        HistoryOp::PushTag {
            remote: "origin".into(),
            name: "v1.0".into(),
        },
    );
    assert_eq!(repos.git(&remote, &["tag", "--list"]), "v1.0");
    repos.ok(
        &repo,
        HistoryOp::DeleteTag {
            name: "v1.0".into(),
        },
    );
    assert!(repos.git(&repo, &["tag", "--list"]).is_empty());
    assert_eq!(
        repos.git(&remote, &["tag", "--list"]),
        "v1.0",
        "remote tags are left alone"
    );
}

#[test]
fn a_branch_is_pushed_with_its_own_upstream_renamed_and_deleted_on_the_remote() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let remote = repos.bare("branches.git");
    let repo = repos.init("branches");
    repos.commit(&repo, "a.txt", "1\n", "one");
    repos.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    repos.git(&repo, &["branch", "feat"]);
    let options = repos.options();
    let preview = build_branch_push_preview(&repo, "feat", None, &options).expect("preview");
    assert!(preview.set_upstream);
    assert_eq!(
        preview.args().last().map(String::as_str),
        Some("refs/heads/feat:refs/heads/feat")
    );
    let pushed = repos.run(&repo, GitOp::Push(preview));
    assert!(pushed.ok, "{pushed:?}");
    assert!(!repos.git(&remote, &["branch", "--list", "feat"]).is_empty());
    assert_eq!(
        repos.git(&repo, &["branch", "--show-current"]),
        "main",
        "HEAD stays"
    );
    repos.ok(
        &repo,
        HistoryOp::RenameBranch {
            old: "feat".into(),
            new: "feature".into(),
        },
    );
    assert!(
        !repos
            .git(&repo, &["branch", "--list", "feature"])
            .is_empty()
    );
    repos.ok(
        &repo,
        HistoryOp::DeleteRemoteBranch {
            remote: "origin".into(),
            branch: "feat".into(),
        },
    );
    assert!(repos.git(&remote, &["branch", "--list", "feat"]).is_empty());
}

#[test]
fn the_log_pages_every_branch_and_decorates_refs() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("pages");
    for i in 0..12 {
        repos.commit(&repo, "a.txt", &format!("{i}\n"), &format!("main {i}"));
    }
    repos.git(&repo, &["switch", "-q", "-c", "side", "HEAD~6"]);
    repos.commit(&repo, "s.txt", "s\n", "side tip");
    repos.git(&repo, &["switch", "-q", "main"]);
    repos.git(&repo, &["tag", "-a", "-m", "release", "v2"]);
    let options = repos.options();
    let all = load_log(&repo, 100, LogScope::All, &options).expect("all");
    assert_eq!(all.commits.len(), 13);
    let current = load_log(&repo, 100, LogScope::Current, &options).expect("current");
    assert_eq!(current.commits.len(), 12, "the side tip is not on main");
    let page = load_log(&repo, 5, LogScope::All, &options).expect("page");
    assert!(page.more && page.commits.len() == 5);
    let main_tip = repos.git(&repo, &["rev-parse", "main"]);
    let tip = all
        .commits
        .iter()
        .find(|c| c.sha == main_tip)
        .expect("main tip in the log");
    let pills = parse_decorations(&tip.refs);
    assert!(
        pills
            .iter()
            .any(|p| p.kind == RefKind::Local && p.current && p.name == "main")
    );
    assert!(
        pills
            .iter()
            .any(|p| p.kind == RefKind::Tag && p.name == "v2")
    );
    let graph = layout_graph(
        all.commits
            .iter()
            .map(|c| (c.sha.as_str(), c.parents.as_slice())),
        false,
    );
    assert_eq!(graph.width, 2);
    fs::write(repo.join("a.txt"), "stash me\n").expect("dirty");
    repos.git(&repo, &["stash", "push", "-q", "-m", "keep"]);
    let stashes = load_stashes(&repo, &options).expect("stashes");
    assert_eq!(stashes[0].base, repos.head(&repo));
    assert_eq!(stashes[0].sha, repos.sha(&repo, "stash@{0}"));
}

#[test]
fn commit_details_and_branch_comparisons_list_files_with_counts() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("detail");
    repos.commit(&repo, "a.txt", "1\n2\n", "one");
    repos.git(&repo, &["switch", "-q", "-c", "topic"]);
    fs::write(repo.join("a.txt"), "1\nchanged\n3\n").expect("a");
    fs::write(repo.join("n.txt"), "n\n").expect("n");
    repos.git(&repo, &["add", "-A"]);
    repos.git(&repo, &["commit", "-q", "-m", "Topic work\n\nWith a body"]);
    let options = repos.options();
    let head = repos.head(&repo);
    let detail = load_commit_detail(&repo, &head, &options).expect("detail");
    assert_eq!(detail.message, "Topic work\n\nWith a body");
    assert_eq!(detail.parents.len(), 1);
    let a = detail
        .files
        .iter()
        .find(|f| f.change.path == "a.txt")
        .expect("a");
    assert_eq!((a.added, a.removed), (Some(2), Some(1)));
    repos.git(&repo, &["switch", "-q", "main"]);
    let compared = load_compare_files(&repo, "HEAD...topic", &options).expect("compare");
    assert_eq!(compared.len(), 2);
    let range = PatchSource::Range("HEAD...topic".into());
    let patch = load_patch(&repo, &range, "n.txt", &options).expect("patch");
    assert_eq!(patch.hunks[0].lines, ["+n"]);
    assert!(
        repos
            .raw(&repo, &["rev-parse", "--verify", "-q", "HEAD~1"])
            .stdout
            .is_empty()
    );
}

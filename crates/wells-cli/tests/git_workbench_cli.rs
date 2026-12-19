use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use wells_app::review::{
    BranchRef, CancelToken, CommitRequest, FailureKind, GitOp, LogScope, OpReport, PatchSource,
    ReviewOptions, StashVerb, build_pr_draft, build_push_preview, layout_graph, load_branch_status,
    load_branches, load_commit_files, load_log, load_patch, load_stashes, load_status, repo_root,
    run_git_op, switch_args,
};
use wells_test_harness::{
    TestSandbox, is_process_alive, wait_for_file, wait_until_blocking, write_script,
};

const RECORD: &str =
    "printf '%s\\n' \"$PWD\" \"$@\" >> \"${0%/*}/$(/usr/bin/basename \"$0\").log\"";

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
        let output = self
            .sandbox
            .git_command(dir)
            .expect("git command")
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn init(&self, name: &str) -> PathBuf {
        let repo = self.sandbox.root_dir().join(name);
        fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        repo
    }

    fn commit(&self, repo: &Path, file: &str, body: &str) {
        fs::write(repo.join(file), body).expect("write");
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", file]);
    }

    fn bare(&self, name: &str) -> PathBuf {
        let remote = self.sandbox.root_dir().join(name);
        fs::create_dir_all(&remote).expect("remote");
        self.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        remote
    }

    fn add_origin(&self, repo: &Path, remote: &Path) {
        let url = remote.display().to_string();
        self.git(repo, &["remote", "add", "origin", &url]);
    }

    fn run(&self, repo: &Path, op: GitOp) -> OpReport {
        let has_commits = load_branch_status(repo, &self.options()).is_ok_and(|b| b.has_commits);
        run_git_op(
            repo,
            &op,
            has_commits,
            &self.options(),
            &CancelToken::default(),
        )
    }

    fn ok(&self, repo: &Path, op: GitOp) {
        let report = self.run(repo, op);
        assert!(report.ok, "{report:?}");
    }

    fn fails(&self, repo: &Path, op: GitOp, kind: FailureKind) -> OpReport {
        let report = self.run(repo, op);
        assert_eq!(report.kind, Some(kind), "{report:?}");
        report
    }

    fn fake(&self, name: &str, body: &str) {
        write_script(&self.bin, name, &format!("{RECORD}\n{body}")).expect(name);
    }

    fn calls(&self, name: &str) -> String {
        fs::read_to_string(self.bin.join(format!("{name}.log"))).unwrap_or_default()
    }

    fn push_preview(&self, repo: &Path) -> Result<wells_app::review::PushPreview, String> {
        let options = self.options();
        let status = load_branch_status(repo, &options).expect("status");
        build_push_preview(repo, &status, &options)
    }

    fn pr_draft(&self, repo: &Path) -> Result<wells_app::review::PrDraft, String> {
        let options = self.options();
        let status = load_branch_status(repo, &options).expect("status");
        build_pr_draft(repo, &status, &options)
    }
}

fn hunk(patch: String, reverse: bool) -> GitOp {
    GitOp::ApplyHunk { patch, reverse }
}

fn commit(message: &str, amend: bool) -> GitOp {
    GitOp::Commit(CommitRequest {
        message: message.to_owned(),
        amend,
    })
}

fn stash(verb: StashVerb, index: usize) -> GitOp {
    GitOp::Stash { verb, index }
}

fn stash_push(message: &str) -> GitOp {
    GitOp::StashPush {
        message: message.to_owned(),
    }
}

fn delete(name: &str, force: bool) -> GitOp {
    GitOp::DeleteBranch {
        name: name.to_owned(),
        force,
    }
}

fn switch(target: &BranchRef, refs: &[BranchRef]) -> GitOp {
    GitOp::Switch {
        args: switch_args(target, refs),
        label: target.name.clone(),
    }
}

fn numbered(lines: std::ops::Range<u32>) -> String {
    lines.map(|i| format!("line {i}\n")).collect()
}

fn two_hunk_repo(repos: &Repos<'_>) -> PathBuf {
    let repo = repos.init("hunks");
    repos.commit(&repo, "f.txt", &numbered(0..40));
    let edited = numbered(0..40)
        .replace("line 2\n", "line 2 changed\n")
        .replace("line 35\n", "line 35 changed\n");
    fs::write(repo.join("f.txt"), edited).expect("edit");
    repo
}

#[test]
fn a_single_hunk_is_staged_and_unstaged_through_the_index() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = two_hunk_repo(&repos);
    let options = repos.options();
    let patch = load_patch(&repo, &PatchSource::Unstaged, "f.txt", &options).expect("patch");
    assert_eq!(patch.hunks.len(), 2);
    assert!(patch.can_stage_hunks());
    repos.ok(&repo, hunk(patch.hunk_patch(1).expect("hunk"), false));
    let cached = repos.git(&repo, &["diff", "--cached"]);
    assert!(cached.contains("+line 35 changed") && !cached.contains("line 2 changed"));
    let status = load_status(&repo, &options).expect("status");
    assert_eq!((status.staged.len(), status.unstaged.len()), (1, 1));

    let index = load_patch(&repo, &PatchSource::Staged, "f.txt", &options).expect("staged");
    assert_eq!(index.hunks.len(), 1);
    repos.ok(&repo, hunk(index.hunk_patch(0).expect("staged hunk"), true));
    assert!(repos.git(&repo, &["diff", "--cached"]).is_empty());
    let again = load_patch(&repo, &PatchSource::Unstaged, "f.txt", &options).expect("p");
    assert_eq!(again.hunks.len(), 2);
}

#[test]
fn a_stale_hunk_is_refused_without_touching_the_index() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = two_hunk_repo(&repos);
    let options = repos.options();
    let patch = load_patch(&repo, &PatchSource::Unstaged, "f.txt", &options).expect("patch");
    let stale = patch
        .hunk_patch(0)
        .expect("h")
        .replace("\n-line 2\n", "\n-line 2 stale\n");
    repos.fails(&repo, hunk(stale, false), FailureKind::Failed);
    assert!(repos.git(&repo, &["diff", "--cached"]).is_empty());
}

#[test]
fn staging_unstaging_and_committing_work_in_an_unborn_repo() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("commit");
    fs::write(repo.join("a.txt"), "a\n").expect("a");
    fs::write(repo.join("b.txt"), "b\n").expect("b");
    let options = repos.options();
    repos.ok(&repo, GitOp::StageAll);
    repos.ok(&repo, GitOp::Unstage(vec!["b.txt".into()]));
    let status = load_status(&repo, &options).expect("status");
    assert_eq!(status.staged.len(), 1);
    assert!(!status.branch.has_commits);

    let report = repos.run(&repo, commit("First\n\nbody", false));
    assert!(
        report.ok && report.message.starts_with("Committed ") && report.message.ends_with("First"),
        "{report:?}"
    );
    repos.ok(&repo, commit("First, amended", true));
    assert_eq!(repos.git(&repo, &["log", "--format=%s"]), "First, amended");
    repos.fails(&repo, commit("x", false), FailureKind::NothingToCommit);
    let nested = repo.join("sub/dir");
    fs::create_dir_all(&nested).expect("nested");
    let root = repo_root(&nested, &options).expect("root");
    assert_eq!(root, repo.canonicalize().expect("c").display().to_string());
}

#[test]
fn discard_restores_tracked_files_and_removes_untracked_ones() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("discard");
    repos.commit(&repo, "a.txt", "a\n");
    fs::write(repo.join("a.txt"), "changed\n").expect("edit");
    fs::write(repo.join("b.txt"), "b\n").expect("new");
    let options = repos.options();
    let discard = load_status(&repo, &options).expect("status").unstaged;
    assert_eq!(discard.len(), 2);
    repos.ok(&repo, GitOp::Discard(discard));
    assert_eq!(fs::read_to_string(repo.join("a.txt")).expect("a"), "a\n");
    assert!(!repo.join("b.txt").exists());
    assert!(load_status(&repo, &options).expect("clean").is_clean());
}

fn hook(repo: &Path, body: &str) {
    write_script(&repo.join(".git/hooks"), "pre-commit", body).expect("hook");
}

fn staged_repo(repos: &Repos<'_>) -> PathBuf {
    let repo = repos.init("hooks");
    repos.commit(&repo, "seed.txt", "seed\n");
    fs::write(repo.join("a.txt"), "a\n").expect("a");
    repos.ok(&repo, GitOp::StageAll);
    repo
}

#[test]
fn a_failing_pre_commit_hook_reports_its_output() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = staged_repo(&repos);
    hook(&repo, "echo 'lint: 2 problems in a.txt' >&2\nexit 1");
    let failed = repos.fails(&repo, commit("Add a", false), FailureKind::Hook);
    assert!(failed.message.contains("hook"), "{}", failed.message);
    assert!(
        failed.output.contains("lint: 2 problems in a.txt"),
        "{}",
        failed.output
    );
    assert_eq!(repos.git(&repo, &["log", "--format=%s"]), "seed.txt");
}

#[test]
fn a_slow_hook_is_cancelled_with_its_whole_process_group() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = staged_repo(&repos);
    let pid_file = sandbox.root_dir().join("hook.pid");
    let script = format!("/bin/sleep 30 &\necho $! > '{}'\nwait", pid_file.display());
    hook(&repo, &script);
    let cancel = CancelToken::default();
    let started = Instant::now();
    let worker = {
        let (repo, cancel, options) = (repo.clone(), cancel.clone(), repos.options());
        thread::spawn(move || run_git_op(&repo, &commit("Add a", false), true, &options, &cancel))
    };
    let pid = wait_for_file(&pid_file, Duration::from_secs(10)).expect("hook started");
    cancel.cancel();
    let cancelled = worker.join().expect("worker");
    assert_eq!(
        cancelled.kind,
        Some(FailureKind::Cancelled),
        "{cancelled:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid: u32 = pid.trim().parse().expect("pid");
    wait_until_blocking(Duration::from_secs(3), "hook sleep exits", || {
        !is_process_alive(pid)
    })
    .expect("the hook's sleep survived the cancel");
}

#[test]
fn a_hook_slower_than_the_commit_timeout_is_stopped() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = staged_repo(&repos);
    hook(&repo, "/bin/sleep 30");
    let quick = ReviewOptions {
        commit_timeout: Duration::from_millis(300),
        ..repos.options()
    };
    let started = Instant::now();
    let op = commit("Add a", false);
    let timed = run_git_op(&repo, &op, true, &quick, &CancelToken::default());
    assert_eq!(timed.kind, Some(FailureKind::TimedOut), "{timed:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(repos.git(&repo, &["log", "--format=%s"]), "seed.txt");
}

fn branch<'b>(refs: &'b [BranchRef], name: &str) -> &'b BranchRef {
    refs.iter()
        .find(|b| b.name == name)
        .unwrap_or_else(|| panic!("{name} missing"))
}

fn diverged_branches(repos: &Repos<'_>) -> PathBuf {
    let repo = repos.init("branches");
    repos.commit(&repo, "a.txt", "1\n");
    let first = repos.git(&repo, &["rev-parse", "--short", "HEAD"]);
    repos.commit(&repo, "a.txt", "2\n");
    let create = GitOp::CreateBranch {
        name: "old".into(),
        start: Some(first),
    };
    repos.ok(&repo, create);
    repos.commit(&repo, "b.txt", "only on old\n");
    repo
}

#[test]
fn switching_refuses_to_overwrite_local_changes_and_explains_why() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = diverged_branches(&repos);
    let refs = load_branches(&repo, &repos.options()).expect("branches");
    assert!(branch(&refs, "old").current);
    let main = branch(&refs, "main");
    fs::write(repo.join("a.txt"), "dirty\n").expect("dirty");
    let blocked = repos.fails(&repo, switch(main, &refs), FailureKind::LocalChanges);
    assert!(
        blocked.output.contains("would be overwritten"),
        "{}",
        blocked.output
    );
    repos.git(&repo, &["checkout", "--", "a.txt"]);
    repos.ok(&repo, switch(main, &refs));
    repos.fails(&repo, delete("old", false), FailureKind::NotMerged);
    repos.ok(&repo, delete("old", true));
    assert!(repos.git(&repo, &["branch", "--list", "old"]).is_empty());
}

#[test]
fn a_remote_branch_is_switched_to_as_a_tracking_branch() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("tracking");
    repos.commit(&repo, "a.txt", "1\n");
    let remote = repos.bare("origin.git");
    repos.add_origin(&repo, &remote);
    repos.git(&repo, &["push", "-q", "origin", "main:feature"]);
    repos.git(&repo, &["fetch", "-q", "origin"]);
    let options = repos.options();
    let refs = load_branches(&repo, &options).expect("remote branches");
    let feature = branch(&refs, "origin/feature");
    assert!(feature.remote);
    repos.ok(&repo, switch(feature, &refs));
    let refs = load_branches(&repo, &options).expect("after");
    let upstream = branch(&refs, "feature").upstream.clone();
    assert_eq!(upstream.as_deref(), Some("origin/feature"));
}

#[test]
fn stashes_include_untracked_files_and_list_newest_first() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("stash");
    repos.commit(&repo, "a.txt", "1\n");
    let options = repos.options();
    fs::write(repo.join("a.txt"), "2\n").expect("edit");
    fs::write(repo.join("new.txt"), "n\n").expect("new");
    repos.ok(&repo, stash_push("wip one"));
    assert!(load_status(&repo, &options).expect("s").is_clean());
    fs::write(repo.join("a.txt"), "3\n").expect("edit");
    repos.ok(&repo, stash_push(""));
    let stashes = load_stashes(&repo, &options).expect("list");
    assert_eq!(stashes.len(), 2);
    assert!(stashes[1].message.contains("wip one"));
}

#[test]
fn stash_apply_pop_and_drop_keep_the_stash_on_failure() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("stash");
    repos.commit(&repo, "a.txt", "1\n");
    let options = repos.options();
    fs::write(repo.join("new.txt"), "n\n").expect("new");
    repos.ok(&repo, stash_push("wip one"));
    fs::write(repo.join("a.txt"), "3\n").expect("edit");
    repos.ok(&repo, stash_push(""));
    repos.ok(&repo, stash(StashVerb::Apply, 1));
    assert!(repo.join("new.txt").exists());
    fs::write(repo.join("a.txt"), "dirty\n").expect("dirty");
    assert!(!repos.run(&repo, stash(StashVerb::Pop, 0)).ok);
    assert_eq!(load_stashes(&repo, &options).expect("kept").len(), 2);
    repos.git(&repo, &["checkout", "--", "a.txt"]);
    repos.git(&repo, &["clean", "-fq"]);
    repos.ok(&repo, stash(StashVerb::Pop, 0));
    repos.ok(&repo, stash(StashVerb::Drop, 0));
    assert!(load_stashes(&repo, &options).expect("empty").is_empty());
    assert_eq!(fs::read_to_string(repo.join("a.txt")).expect("a"), "3\n");
}

#[test]
fn push_previews_set_the_upstream_then_push_to_a_local_bare_origin() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let remote = repos.bare("origin.git");
    let repo = repos.init("app");
    repos.commit(&repo, "a.txt", "1\n");
    repos.commit(&repo, "b.txt", "2\n");
    repos.add_origin(&repo, &remote);
    let preview = repos.push_preview(&repo).expect("preview");
    assert!(preview.set_upstream);
    let target = (preview.remote.as_str(), preview.remote_branch.as_str());
    assert_eq!(target, ("origin", "main"));
    assert_eq!(preview.commits.len(), 2);
    assert!(preview.commits[0].ends_with("b.txt"));
    assert!(!preview.command_line().contains("force"));
    repos.ok(&repo, GitOp::Push(preview));
    assert_eq!(
        repos.git(&remote, &["log", "--format=%s", "main"]),
        "b.txt\na.txt"
    );
    let status = load_branch_status(&repo, &repos.options()).expect("tracked");
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    let err = repos.push_preview(&repo).expect_err("up to date");
    assert!(err.contains("Nothing to push"), "{err}");
}

fn cloned_pair(repos: &Repos<'_>) -> (PathBuf, PathBuf, PathBuf) {
    let remote = repos.bare("origin.git");
    let repo = repos.init("app");
    repos.commit(&repo, "a.txt", "1\n");
    repos.add_origin(&repo, &remote);
    repos.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let other = repos.sandbox.root_dir().join("other");
    let (from, to) = (remote.display().to_string(), other.display().to_string());
    repos.git(repos.sandbox.root_dir(), &["clone", "-q", &from, &to]);
    (remote, repo, other)
}

#[test]
fn fetch_then_pull_fast_forwards_and_diverged_branches_are_explained() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let (_remote, repo, other) = cloned_pair(&repos);
    repos.commit(&other, "c.txt", "3\n");
    repos.git(&other, &["push", "-q", "origin", "main"]);
    repos.ok(&repo, GitOp::Fetch);
    let behind = load_branch_status(&repo, &repos.options()).expect("behind");
    assert_eq!(behind.behind, 1);
    repos.ok(&repo, GitOp::Pull);
    assert!(repo.join("c.txt").exists());

    repos.commit(&other, "d.txt", "4\n");
    repos.git(&other, &["push", "-q", "origin", "main"]);
    repos.commit(&repo, "e.txt", "5\n");
    let diverged = repos.fails(&repo, GitOp::Pull, FailureKind::NotFastForward);
    assert!(diverged.message.contains("--ff-only"));
}

#[test]
fn a_push_behind_the_remote_is_rejected_and_never_forced() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let (remote, repo, other) = cloned_pair(&repos);
    repos.commit(&other, "d.txt", "4\n");
    repos.git(&other, &["push", "-q", "origin", "main"]);
    repos.commit(&repo, "e.txt", "5\n");
    repos.ok(&repo, GitOp::Fetch);
    let preview = repos.push_preview(&repo).expect("ahead preview");
    assert!(!preview.set_upstream && preview.commits.len() == 1);
    repos.fails(&repo, GitOp::Push(preview), FailureKind::Rejected);
    assert_eq!(
        repos.git(&remote, &["log", "-1", "--format=%s", "main"]),
        "d.txt"
    );
}

#[test]
fn network_auth_failures_never_prompt_and_point_to_a_terminal() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = repos.init("auth");
    repos.commit(&repo, "a.txt", "1\n");
    repos.fake(
        "git-remote-fake",
        "echo \"GIT_TERMINAL_PROMPT=$GIT_TERMINAL_PROMPT\" >> \"${0%/*}/helper.env\"\necho \"fatal: Authentication failed for 'https://example.invalid/app.git/'\" >&2\nexit 128",
    );
    repos.git(&repo, &["remote", "add", "origin", "fake::example"]);
    let fetch = repos.fails(&repo, GitOp::Fetch, FailureKind::Auth);
    assert!(
        fetch.message.contains("run `git fetch` in a terminal"),
        "{}",
        fetch.message
    );
    let preview = repos.push_preview(&repo).expect("preview");
    repos.fails(&repo, GitOp::Push(preview), FailureKind::Auth);
    let env = fs::read_to_string(repos.bin.join("helper.env")).expect("helper ran");
    assert!(env.lines().all(|l| l == "GIT_TERMINAL_PROMPT=0"), "{env}");
}

fn merged_repo(repos: &Repos<'_>) -> PathBuf {
    let repo = repos.init("log");
    repos.commit(&repo, "a.txt", "1\n");
    repos.git(&repo, &["switch", "-q", "-c", "side"]);
    repos.commit(&repo, "side.txt", "s\n");
    repos.git(&repo, &["switch", "-q", "main"]);
    repos.commit(&repo, "b.txt", "2\n");
    repos.git(
        &repo,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    repo
}

#[test]
fn the_log_has_a_graph_and_pages_and_handles_unborn_repos() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = merged_repo(&repos);
    let options = repos.options();
    let page = load_log(&repo, 300, LogScope::All, &options).expect("log");
    assert_eq!(page.commits.len(), 4);
    assert!(!page.more);
    let graph = layout_graph(
        page.commits
            .iter()
            .map(|c| (c.sha.as_str(), c.parents.as_slice())),
        false,
    );
    assert!(graph.rows[0].merge);
    assert_eq!(graph.width, 2, "{graph:?}");
    assert!(page.commits[0].refs.contains("refs/heads/main"));
    let limited = load_log(&repo, 2, LogScope::All, &options).expect("limited");
    assert!(limited.more && limited.commits.len() == 2);
    let unborn = repos.init("empty");
    assert!(
        load_log(&unborn, 10, LogScope::All, &options)
            .expect("unborn")
            .commits
            .is_empty()
    );
}

#[test]
fn a_merge_commit_lists_its_files_against_the_first_parent() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = merged_repo(&repos);
    let options = repos.options();
    let sha = load_log(&repo, 1, LogScope::All, &options)
        .expect("log")
        .commits[0]
        .sha
        .clone();
    let files = load_commit_files(&repo, &sha, &options).expect("files");
    let paths: Vec<&str> = files.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["side.txt"]);
    let source = PatchSource::Commit(sha);
    let diff = load_patch(&repo, &source, "side.txt", &options).expect("diff");
    assert_eq!(diff.hunks.len(), 1);
    assert!(diff.hunks[0].lines.contains(&"+s".to_owned()));
}

fn pushed_feature(repos: &Repos<'_>, name: &str, url: &str) -> PathBuf {
    let remote = repos.bare(&format!("{name}.git"));
    let repo = repos.init(name);
    repos.commit(&repo, "a.txt", "1\n");
    repos.add_origin(&repo, &remote);
    repos.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    repos.git(&repo, &["remote", "set-head", "origin", "main"]);
    repos.git(&repo, &["switch", "-q", "-c", "feat/AB-12-login"]);
    repos.commit(&repo, "login.txt", "l\n");
    repos.git(&repo, &["push", "-q", "-u", "origin", "feat/AB-12-login"]);
    repos.git(&repo, &["remote", "set-url", "origin", url]);
    repo
}

#[test]
fn a_github_pr_is_created_with_a_fake_gh_in_the_repo() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let repo = pushed_feature(&repos, "gh", "https://github.com/acme/app.git");
    let missing = repos.pr_draft(&repo).expect_err("no gh");
    assert!(missing.contains("Install the `gh` CLI"), "{missing}");
    repos.fake("gh", "echo 'https://github.com/acme/app/pull/7'");
    let draft = repos.pr_draft(&repo).expect("draft");
    assert_eq!(draft.title, "AB-12 login.txt");
    assert_eq!(draft.base.as_deref(), Some("main"));
    let report = repos.run(&repo, GitOp::CreatePr(draft));
    assert!(
        report.ok && report.message.contains("/pull/7"),
        "{report:?}"
    );
    let calls = repos.calls("gh");
    let dir = repo.canonicalize().expect("c").display().to_string();
    assert!(calls.starts_with(&dir), "{calls}");
    assert!(
        calls.contains("pr\ncreate\n--title\nAB-12 login.txt\n--body\n"),
        "{calls}"
    );
    assert!(
        calls.contains("--head\nfeat/AB-12-login\n--base\nmain"),
        "{calls}"
    );

    let login = "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4";
    repos.fake("gh", login);
    let draft = repos.pr_draft(&repo).expect("draft again");
    let denied = repos.fails(&repo, GitOp::CreatePr(draft), FailureKind::Auth);
    assert!(
        denied.message.contains("gh auth login"),
        "{}",
        denied.message
    );
}

#[test]
fn a_gitlab_mr_is_created_with_a_fake_glab_after_the_branch_is_pushed() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repos::new(&sandbox);
    let lab = pushed_feature(&repos, "lab", "git@gitlab.example.com:acme/app.git");
    repos.fake(
        "glab",
        "echo 'https://gitlab.example.com/acme/app/-/merge_requests/3'",
    );
    let draft = repos.pr_draft(&lab).expect("glab draft");
    let report = repos.run(&lab, GitOp::CreatePr(draft));
    assert!(
        report.ok && report.message.contains("merge request"),
        "{report:?}"
    );
    let calls = repos.calls("glab");
    let title = "mr\ncreate\n--title\nAB-12 login.txt\n--description\n";
    assert!(calls.contains(title), "{calls}");
    let branches = "--source-branch\nfeat/AB-12-login\n--target-branch\nmain\n--yes";
    assert!(calls.contains(branches), "{calls}");

    repos.commit(&lab, "more.txt", "m\n");
    let err = repos.pr_draft(&lab).expect_err("unpushed");
    assert!(err.contains("Push your 1 new commit"), "{err}");
}

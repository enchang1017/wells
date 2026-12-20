use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use wells_app::desktop_actions::{ActionEnvironment, prepare_action};
use wells_app::panels::GitFile;
use wells_app::review::{
    BranchStatus, DiffLineKind, DiffState, FileDiff, ForgeKind, ForgeState, PrState, ReviewOptions,
    launch, load_branch_status, load_file_diff, load_forge_state, load_worktrees,
    plan_open_in_editor, plan_open_url,
};
use wells_core::desktop_control::{
    DesktopControlHub, DesktopControlServer, DesktopReply, DesktopRequest, DesktopServerInfo,
    WindowRegistration, desktop_socket_path,
};
use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{
    DesktopCall, DesktopRunActionParams, DesktopRunActionResult, DesktopSelection, DesktopSpaceRef,
    DesktopTabRef, desktop_error_code,
};
use wells_test_harness::{TestSandbox, wait_for_file, write_script};

const WINDOW_ID: u64 = 9;
const RECORD: &str =
    "printf '%s\\n' \"$PWD\" \"$@\" >> \"${0%/*}/$(/usr/bin/basename \"$0\").log\"";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Repo<'a> {
    sandbox: &'a TestSandbox,
    bin: PathBuf,
}

impl<'a> Repo<'a> {
    fn new(sandbox: &'a TestSandbox) -> Self {
        let bin = sandbox.root_dir().join("fake-bin");
        fs::create_dir_all(&bin).expect("bin");
        Self { sandbox, bin }
    }

    fn options(&self) -> ReviewOptions {
        ReviewOptions {
            search_path: self.bin.display().to_string(),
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

    fn fake(&self, name: &str, body: &str) {
        write_script(&self.bin, name, &format!("{RECORD}\n{body}")).expect(name);
    }

    fn calls(&self, name: &str) -> String {
        fs::read_to_string(self.bin.join(format!("{name}.log"))).unwrap_or_default()
    }
}

fn file(code: &str, path: &str, orig: Option<&str>) -> GitFile {
    GitFile {
        code: code.to_owned(),
        path: path.to_owned(),
        orig_path: orig.map(str::to_owned),
    }
}

fn diverged(repos: &Repo<'_>) -> PathBuf {
    let remote = repos.sandbox.root_dir().join("remote.git");
    fs::create_dir_all(&remote).expect("remote");
    repos.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = repos.init("app");
    repos.commit(&repo, "a.txt", "1\n");
    let options = repos.options();
    let local = load_branch_status(&repo, &options).expect("local");
    assert_eq!(local.tracking(), "no upstream (not pushed)");
    let url = remote.display().to_string();
    repos.git(&repo, &["remote", "add", "origin", &url]);
    repos.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    repos.commit(&repo, "b.txt", "2\n");
    repos.git(&repo, &["push", "-q", "origin", "main"]);
    repos.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    repos.commit(&repo, "c.txt", "3\n");
    repos.commit(&repo, "d.txt", "4\n");
    repo
}

#[test]
fn branch_tracking_follows_a_real_upstream() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let repo = diverged(&repos);
    let status = load_branch_status(&repo, &options).expect("tracked");
    assert_eq!(status.label(), "main ↑2 ↓1");
    assert_eq!(status.upstream_remote(), Some("origin"));
    assert!(!status.dirty);

    repos.git(&repo, &["checkout", "-q", "--detach"]);
    let detached = load_branch_status(&repo, &options).expect("detached");
    assert_eq!(detached.label(), "detached");
    let plain = sandbox.root_dir().join("plain");
    fs::create_dir_all(&plain).expect("plain");
    let err = load_branch_status(&plain, &options).expect_err("not a repo");
    assert!(err.to_lowercase().contains("not a git repository"), "{err}");
}

#[test]
fn linked_worktrees_are_listed_with_their_branches() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let repo = repos.init("app");
    repos.commit(&repo, "a.txt", "1\n");
    let linked = sandbox.root_dir().join("app-feat");
    let path = linked.display().to_string();
    repos.git(&repo, &["worktree", "add", "-q", "-b", "feat", &path]);
    let trees = load_worktrees(&repo, &options).expect("worktrees");
    assert_eq!(trees.len(), 2);
    assert_eq!(trees[1].branch.as_deref(), Some("feat"));
    let feat = load_branch_status(&linked, &options).expect("feat");
    assert_eq!(feat.label(), "feat");
    assert_eq!(feat.upstream, None);
}

fn diff_of(repo: &Path, f: &GitFile, options: &ReviewOptions) -> FileDiff {
    match load_file_diff(repo, f, true, options) {
        DiffState::Diff(diff) => diff,
        other => panic!("{}: {other:?}", f.path),
    }
}

#[test]
fn file_diffs_cover_modified_deleted_renamed_untracked_and_binary() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let repo = repos.init("diffs");
    repos.commit(&repo, "keep.txt", "a\nb\n");
    repos.commit(&repo, "gone.txt", "bye\n");
    repos.commit(&repo, "old.txt", "same\ncontent\nhere\n");
    fs::write(repo.join("keep.txt"), "a\nB\n").expect("edit");
    fs::remove_file(repo.join("gone.txt")).expect("delete");
    repos.git(&repo, &["mv", "old.txt", "new.txt"]);
    fs::write(repo.join("fresh.txt"), "x\n").expect("untracked");
    fs::write(repo.join("img.bin"), [0_u8, 159, 146, 150, 0, 1, 2]).expect("binary");

    let modified = diff_of(&repo, &file(" M", "keep.txt", None), &options);
    assert_eq!((modified.added, modified.removed), (1, 1));
    assert!(modified.lines.iter().any(|l| l.kind == DiffLineKind::Hunk));
    assert_eq!(
        diff_of(&repo, &file(" D", "gone.txt", None), &options).removed,
        1
    );
    let renamed = diff_of(&repo, &file("R ", "new.txt", Some("old.txt")), &options);
    assert!(
        renamed
            .lines
            .iter()
            .any(|l| l.text.starts_with("rename from"))
    );
    assert_eq!(
        diff_of(&repo, &file("??", "fresh.txt", None), &options).added,
        1
    );
    assert!(diff_of(&repo, &file("??", "img.bin", None), &options).binary);
}

#[test]
fn file_diffs_are_capped_handle_unborn_repos_and_time_out() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let repo = repos.init("big");
    repos.commit(&repo, "seed.txt", "1\n");
    let huge: String = (0..200_000).map(|i| format!("{i:08}\n")).collect();
    fs::write(repo.join("huge.txt"), huge).expect("huge");
    let capped = diff_of(&repo, &file("??", "huge.txt", None), &options);
    assert!(!capped.complete, "1 MiB output cap");
    assert_eq!(capped.lines.len(), wells_app::review::DIFF_MAX_LINES);

    let unborn = repos.init("unborn");
    fs::write(unborn.join("first.txt"), "1\n").expect("first");
    repos.git(&unborn, &["add", "-A"]);
    let first = load_file_diff(&unborn, &file("A ", "first.txt", None), false, &options);
    assert!(
        matches!(first, DiffState::Diff(ref d) if d.added == 1),
        "{first:?}"
    );

    let slow_git = write_script(
        &repo.join("..").join("slow-bin"),
        "git",
        "exec /bin/sleep 5",
    )
    .expect("slow git");
    let hurried = ReviewOptions {
        git: slow_git,
        git_timeout: Duration::from_millis(200),
        ..options
    };
    let started = Instant::now();
    let state = load_file_diff(&repo, &file("??", "huge.txt", None), true, &hurried);
    assert!(matches!(state, DiffState::TimedOut(_)), "{state:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

fn branch(head: &str, upstream: Option<&str>) -> BranchStatus {
    BranchStatus {
        head: Some(head.to_owned()),
        upstream: upstream.map(str::to_owned),
        has_commits: true,
        ..BranchStatus::default()
    }
}

fn assert_read_only(log: &str) {
    for verb in ["push", "create", "merge", "token"] {
        assert!(!log.contains(verb), "{verb} in {log}");
    }
}

#[test]
fn github_status_comes_from_fake_gh_and_never_writes() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let hub = repos.init("hub");
    repos.git(
        &hub,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    let feat = branch("feat", Some("origin/feat"));
    let state = || load_forge_state(&hub, &feat, &options);

    assert_eq!(state(), ForgeState::CliMissing(ForgeKind::GitHub));
    repos.fake(
        "gh",
        "echo 'no pull requests found for branch \"feat\"' >&2; exit 1",
    );
    assert_eq!(state().summary(), "No PR for feat");
    repos.fake(
        "gh",
        "echo 'HTTP 403: Resource not accessible by integration' >&2; exit 1",
    );
    assert!(matches!(
        state(),
        ForgeState::NoPermission(ForgeKind::GitHub, _)
    ));
    repos.fake(
        "gh",
        r#"echo '{"number":5,"title":"T","state":"OPEN","isDraft":true,"url":"https://github.com/o/r/pull/5","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}]}'"#,
    );
    let ready = state();
    let pr = ready.pull_request().expect("pr");
    assert_eq!((pr.number, pr.state), (5, PrState::Draft));
    assert_eq!(ready.summary(), "PR #5 draft · CI passing (1/1)");
    let log = repos.calls("gh");
    assert!(
        log.contains(&hub.display().to_string()),
        "gh runs in the repo"
    );
    assert_read_only(&log);
}

#[test]
fn gitlab_status_uses_glab_and_unknown_hosts_are_explained() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let lab = repos.init("lab");
    let url = "git@gitlab.example.com:g/r.git";
    repos.git(&lab, &["remote", "add", "upstream", url]);
    let tracked = branch("fix", Some("upstream/fix"));
    repos.fake(
        "glab",
        "echo 'glab: 401 Unauthorized. Run glab auth login' >&2; exit 1",
    );
    let login = load_forge_state(&lab, &tracked, &options).summary();
    assert!(login.contains("glab auth login"), "{login}");
    repos.fake(
        "glab",
        r#"echo '{"iid":3,"title":"Fix","state":"opened","web_url":"https://gitlab.example.com/g/r/-/merge_requests/3","head_pipeline":{"status":"failed"}}'"#,
    );
    assert_eq!(
        load_forge_state(&lab, &tracked, &options).summary(),
        "MR !3 open · CI failing (1 of 1)"
    );
    let log = repos.calls("glab");
    assert!(log.contains("mr\nview"), "{log}");
    assert_read_only(&log);

    let other = repos.init("other");
    repos.git(
        &other,
        &["remote", "add", "origin", "git@bitbucket.org:o/r.git"],
    );
    assert_eq!(
        load_forge_state(&other, &tracked, &options),
        ForgeState::Unsupported("bitbucket.org".to_owned())
    );
    let none = repos.init("none");
    assert_eq!(
        load_forge_state(&none, &tracked, &options),
        ForgeState::NoRemote
    );
}

#[test]
fn editors_and_urls_launch_only_tools_on_the_given_path() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let options = repos.options();
    let project = repos.init("proj");
    let err = plan_open_in_editor(&options, &project).expect_err("empty PATH");
    assert!(err.contains("no editor found"), "{err}");

    repos.fake("open", "exit 0");
    let finder = plan_open_in_editor(&options, &project).expect("finder");
    launch(&finder, &options).expect("launch finder");
    let log = wait_for_file(&repos.bin.join("open.log"), Duration::from_secs(5)).expect("open");
    assert!(log.contains(&project.display().to_string()), "{log}");

    repos.fake("zed", "exit 0");
    repos.fake("cursor", "exit 0");
    let plan = plan_open_in_editor(&options, &project).expect("cursor");
    assert_eq!(plan.label, "Cursor");
    launch(&plan, &options).expect("launch cursor");
    let log = wait_for_file(&repos.bin.join("cursor.log"), Duration::from_secs(5)).expect("log");
    assert!(log.contains(&project.display().to_string()));
    assert!(repos.calls("zed").is_empty(), "only one editor starts");

    fs::remove_file(repos.bin.join("open.log")).expect("reset log");
    let url = plan_open_url(&options, "https://github.com/o/r/pull/5").expect("url");
    launch(&url, &options).expect("launch url");
    let log = wait_for_file(&repos.bin.join("open.log"), Duration::from_secs(5)).expect("url");
    assert!(log.contains("https://github.com/o/r/pull/5"), "{log}");
    assert!(plan_open_url(&options, "file:///etc/hosts").is_err());
}

struct ReviewWindow {
    dir: PathBuf,
    options: ReviewOptions,
}

impl ReviewWindow {
    fn selection(&self) -> DesktopSelection {
        let branch = load_branch_status(&self.dir, &self.options).ok();
        let review = branch
            .as_ref()
            .map(|b| load_forge_state(&self.dir, b, &self.options).summary());
        DesktopSelection {
            window: WINDOW_ID,
            surface: "terminal".to_owned(),
            surface_team: None,
            space: DesktopSpaceRef {
                id: "space-1".to_owned(),
                name: "app".to_owned(),
                index: 0,
                count: 1,
                machine: None,
            },
            tab: DesktopTabRef {
                id: 1,
                title: "Tab 1".to_owned(),
                index: 0,
                count: 1,
                pinned: false,
            },
            focused_pane: 1,
            pane_count: 1,
            zoomed: false,
            session: None,
            sidebar_visible: true,
            inspector_open: true,
            layout: Some("Review".to_owned()),
            inbox_unread: None,
            devtools: None,
            git_branch: branch.map(|b| b.label()),
            review,
            issue: None,
            overlays: Vec::new(),
            daemon_connected: false,
            machines: Vec::new(),
        }
    }

    fn open_pr(&self) -> Result<(), String> {
        let branch = load_branch_status(&self.dir, &self.options)?;
        let state = load_forge_state(&self.dir, &branch, &self.options);
        let pr = state.pull_request().ok_or_else(|| state.summary())?;
        launch(&plan_open_url(&self.options, &pr.url)?, &self.options)
    }

    fn run(&self, params: &DesktopRunActionParams) -> DesktopReply {
        let prepared = prepare_action(
            &params.action_id,
            &params.params,
            &ActionEnvironment::default(),
        )?;
        let outcome = match prepared.spec.id {
            "git.open_pr" => self.open_pr(),
            "git.open_in_editor" => plan_open_in_editor(&self.options, &self.dir)
                .and_then(|plan| launch(&plan, &self.options)),
            other => Err(format!("{other} not served")),
        };
        outcome.map_err(|err| {
            JsonRpcError::new(
                desktop_error_code::ACTION_FAILED,
                format!("{}: {err}", params.action_id),
            )
        })?;
        to_value(&DesktopRunActionResult {
            action_id: params.action_id.clone(),
            window: WINDOW_ID,
            status_banner: None,
            selection: self.selection(),
        })
    }

    fn answer(&self, call: &DesktopCall) -> DesktopReply {
        match call {
            DesktopCall::State => to_value(&self.selection()),
            DesktopCall::RunAction(params) => self.run(params),
            _ => Err(JsonRpcError::invalid_request("not supported by this test")),
        }
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> DesktopReply {
    serde_json::to_value(value).map_err(|err| JsonRpcError::internal_error(err.to_string()))
}

struct App {
    _server: DesktopControlServer,
    _registration: WindowRegistration,
}

fn serve(receiver: Receiver<DesktopRequest>, window: ReviewWindow) {
    thread::spawn(move || {
        while let Ok(request) = receiver.recv() {
            let reply = window.answer(&request.call);
            assert!(request.respond(reply), "CLI must wait for the reply");
        }
    });
}

fn start_app(sandbox: &TestSandbox, window: ReviewWindow) -> App {
    let hub = DesktopControlHub::default();
    let (registration, receiver) = hub.register(WINDOW_ID);
    serve(receiver, window);
    let info = DesktopServerInfo {
        pid: std::process::id(),
        app_version: "test".to_owned(),
    };
    let path = desktop_socket_path(sandbox.socket_path(), std::process::id());
    let server =
        DesktopControlServer::start(path, hub, info, Duration::from_secs(15)).expect("server");
    App {
        _server: server,
        _registration: registration,
    }
}

fn wells(sandbox: &TestSandbox, args: &[&str]) -> Output {
    sandbox.run_wells(wells_bin(), args).expect("run wells")
}

#[test]
fn desktop_cli_reports_branch_and_review_and_opens_the_pr() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repos = Repo::new(&sandbox);
    let dir = repos.init("app");
    repos.commit(&dir, "a.txt", "1\n");
    repos.git(&dir, &["remote", "add", "origin", "git@github.com:o/r.git"]);
    repos.fake("open", "exit 0");
    let window = ReviewWindow {
        dir: dir.clone(),
        options: repos.options(),
    };
    let _app = start_app(&sandbox, window);

    let text = wells(&sandbox, &["desktop", "state"]);
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("branch     main"), "{stdout}");
    assert!(
        stdout.contains("review     Install the `gh` CLI"),
        "{stdout}"
    );
    let failed = wells(&sandbox, &["desktop", "run", "git.open_pr", "--json"]);
    assert_eq!(failed.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&failed.stdout).expect("json");
    assert_eq!(error["error"]["code"], desktop_error_code::ACTION_FAILED);

    repos.fake(
        "gh",
        r#"echo '{"number":12,"title":"Review","state":"OPEN","url":"https://github.com/o/r/pull/12","statusCheckRollup":[]}'"#,
    );
    let json = wells(&sandbox, &["desktop", "state", "--json"]);
    let state: Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(state["git_branch"], "main");
    assert_eq!(state["review"], "PR #12 open · no CI checks");
    let opened = wells(&sandbox, &["desktop", "run", "git.open_pr"]);
    assert!(opened.status.success(), "{opened:?}");
    let log = wait_for_file(&repos.bin.join("open.log"), Duration::from_secs(5)).expect("open");
    assert!(log.contains("https://github.com/o/r/pull/12"), "{log}");
    let bad = wells(
        &sandbox,
        &[
            "desktop",
            "run",
            "git.open_in_editor",
            "--param",
            "path=relative",
            "--json",
        ],
    );
    let error: Value = serde_json::from_slice(&bad.stdout).expect("json");
    assert_eq!(
        error["error"]["code"],
        desktop_error_code::INVALID_ACTION_PARAMS
    );
    assert!(repos.calls("gh").lines().all(|l| l != "push"));
}

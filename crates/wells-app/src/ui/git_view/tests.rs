use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{
    RuntimePaths, SessionRecord, TEAM_RECORD_SCHEMA_VERSION, TeamRecord, pid_path_for_socket,
};
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams, DesktopSelection};
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta, TeamRole,
};
use wells_test_harness::{TestSandbox, write_script};

use super::super::{HIT_TARGETS, WellsAppView};
use super::Pending;
use crate::review::{ChangeKind, FailureKind};

const RECORD_ARGS: &str = "printf '%s\\n' \"$@\" >> \"${0%/*}/$(/usr/bin/basename \"$0\").args\"";

struct Fixture {
    sandbox: TestSandbox,
}

impl Fixture {
    fn new() -> Self {
        Self {
            sandbox: TestSandbox::new().expect("sandbox"),
        }
    }

    fn bin(&self) -> PathBuf {
        self.sandbox.state_dir().join("review-bin")
    }

    fn fake(&self, name: &str, body: &str) {
        write_script(&self.bin(), name, &format!("{RECORD_ARGS}\n{body}")).expect(name);
    }

    fn recorded(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin().join(format!("{name}.args"))).unwrap_or_default()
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

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.sandbox.root_dir().join(name);
        std::fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        let body: String = (0..30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(repo.join("a.txt"), body).expect("a");
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "-q", "-m", "seed"]);
        repo
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let paths = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let layout_path = Some(self.sandbox.root_dir().join("layout.json"));
        let dir = self.sandbox.root_dir().join("layouts");
        std::fs::create_dir_all(self.bin()).expect("bin");
        let env = self.sandbox.isolated_git_env().expect("git env");
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.enable_layout_profiles(Some(dir), cx);
            view.panels.review.options.env.clone_from(&env);
            view.panels.git.options.env = env;
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1500.0), px(950.0)));
        settle(vcx);
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        draw(cx);
        cx.run_until_parked();
    }
    draw(cx);
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), gpui::Modifiers::none());
    settle(cx);
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    action_id: &str,
    params: &[(&str, &str)],
) -> Result<serde_json::Value, wells_protocol::JsonRpcError> {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: action_id.to_owned(),
        params,
    });
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    settle(cx);
    reply
}

fn selection(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> DesktopSelection {
    let value = view
        .update_in(cx, |v, window, cx| {
            v.answer_desktop_call(&DesktopCall::State, window, cx)
        })
        .expect("state");
    serde_json::from_value(value).expect("selection")
}

fn use_folder(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, dir: &Path) {
    view.update(cx, |v, _| {
        v.state.layout.spaces[0].default_cwd = Some(dir.display().to_string());
    });
}

fn index_of(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    staged: bool,
    path: &str,
) -> usize {
    view.read_with(cx, |v, _| {
        let status = v.panels.workbench.status()?;
        let list = if staged {
            &status.staged
        } else {
            &status.unstaged
        };
        list.iter().position(|c| c.path == path)
    })
    .unwrap_or_else(|| panic!("{path} is not listed (staged={staged})"))
}

fn report(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> crate::review::OpReport {
    view.read_with(cx, |v, _| v.panels.workbench.report.clone())
        .expect("an operation report")
}

fn pending(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<Pending> {
    view.read_with(cx, |v, _| v.panels.workbench.pending.clone())
}

fn add_team(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, cwd: &str) {
    let member = SessionInfo {
        id: SessionId::new("s-git"),
        address: None,
        name: Some("builder".to_owned()),
        labels: BTreeMap::new(),
        command: vec!["/bin/sh".to_owned()],
        cwd: cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1_000,
        process: ProcessState::Running { pid: 1 },
        status: AgentStatus {
            state: AgentState::Working,
            updated_at_ms: 2_000,
            ..AgentStatus::default()
        },
        meta: SessionMeta {
            team_id: Some("team-g".to_owned()),
            team_name: Some("Git Team".to_owned()),
            role: TeamRole::Lead,
            ..SessionMeta::default()
        },
    };
    let team = TeamRecord {
        schema_version: TEAM_RECORD_SCHEMA_VERSION,
        team_id: "team-g".to_owned(),
        name: "Git Team".to_owned(),
        lead_session_id: Some(SessionId::new("s-git")),
        member_session_ids: vec![SessionId::new("s-git")],
        cwd: cwd.to_owned(),
        created_at_ms: 1_000,
        archived_at_ms: None,
        notes: None,
    };
    view.update(cx, |v, _| {
        v.state.daemon_connected = true;
        let record = SessionRecord::from_spawn(&member, member.created_at_ms);
        v.state.apply_sessions(vec![member]);
        v.state.history.apply_loaded(vec![record], vec![team]);
    });
    settle(cx);
}

fn check_git_segment(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, repo: &Path) {
    assert!(
        bounds("team-Git-team-g").is_some(),
        "Git segment next to Workflow"
    );
    click(cx, "team-Git-team-g");
    assert!(bounds("git-view").is_some());
    let state = selection(view, cx);
    assert_eq!(
        (state.surface.as_str(), state.surface_team.as_deref()),
        ("git", Some("team-g"))
    );
    let root = view.read_with(cx, |v, _| {
        v.panels.workbench.snapshot().map(|s| s.root.clone())
    });
    assert_eq!(
        root.map(PathBuf::from)
            .map(|p| p.canonicalize().expect("c")),
        Some(repo.canonicalize().expect("c"))
    );
    assert!(
        bounds("top-git-badge").is_some(),
        "badge counts changed files"
    );
    assert_eq!(view.read_with(cx, |v, _| v.changed_file_count()), Some(2));
    assert!(bounds("git-change-0").is_some() && bounds("git-commit").is_some());
}

fn check_toggles(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    click(cx, "top-git");
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));
    cx.simulate_keystrokes("cmd-shift-g");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
    cx.simulate_keystrokes("cmd-shift-g");
    settle(cx);
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));

    assert!(
        !view.read_with(cx, |v, _| v.jira_available()),
        "no Jira config in the sandbox"
    );
    click(cx, "top-jira");
    assert!(view.read_with(cx, |v, _| v.panels.issues.open));
    view.update(cx, |v, _| v.panels.issues.close());

    run(view, cx, "panel.focus", &[("panel", "git")]).expect("focus git");
    click(cx, "git-open-full-view");
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
    run(view, cx, "git.open_view", &[]).expect("action");
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
}

#[gpui::test]
fn git_segment_top_icons_dock_button_and_cmd_shift_g_open_the_full_view(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("app");
    std::fs::write(repo.join("new.txt"), "n\n").expect("new");
    std::fs::write(repo.join("a.txt"), "changed\n").expect("edit");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    add_team(&view, cx, &repo.display().to_string());
    check_git_segment(&view, cx, &repo);
    check_toggles(&view, cx);
}

fn stage_file_and_hunk(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let new = index_of(view, cx, false, "new.txt");
    click(cx, &format!("git-stage-{new}"));
    assert_eq!(index_of(view, cx, true, "new.txt"), 0);
    let a = index_of(view, cx, false, "a.txt");
    click(cx, &format!("git-change-{a}"));
    assert!(
        bounds("git-hunk-1").is_some(),
        "two hunks with stage buttons"
    );
    click(cx, "git-hunk-1");
    let cached = fixture.git(repo, &["diff", "--cached", "--", "a.txt"]);
    assert!(
        cached.contains("+line 27 bottom") && !cached.contains("line 1 top"),
        "{cached}"
    );
}

fn commit_with_cmd_enter(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    click(cx, "git-message");
    cx.simulate_input("Stage pieces");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("body line");
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    let done = report(view, cx);
    assert!(done.ok && done.message.contains("Stage pieces"), "{done:?}");
    assert_eq!(
        fixture.git(repo, &["log", "-1", "--format=%B"]),
        "Stage pieces\nbody line"
    );
    assert!(
        fixture
            .git(repo, &["diff", "--", "a.txt"])
            .contains("line 1 top"),
        "first hunk stays unstaged"
    );
    assert!(view.read_with(cx, |v, _| v.panels.workbench.message.is_empty()));
}

fn hook_failure_amend_and_unstage_all(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    write_script(
        &repo.join(".git/hooks"),
        "pre-commit",
        "echo 'pre-commit: trailing whitespace in a.txt' >&2\nexit 1",
    )
    .expect("hook");
    run(view, cx, "git.stage", &[]).expect("stage all");
    run(view, cx, "git.commit", &[("message", "Blocked")]).expect("commit starts");
    let failed = report(view, cx);
    assert_eq!(failed.kind, Some(FailureKind::Hook));
    assert!(bounds("git-report-output").is_some());
    assert!(
        failed.output.contains("trailing whitespace in a.txt"),
        "{}",
        failed.output
    );
    assert_eq!(
        fixture.git(repo, &["log", "--format=%s"]).lines().count(),
        2
    );

    let err = run(view, cx, "git.commit", &[("message", " ")]).expect_err("blank");
    assert!(err.message.contains("must not be empty"), "{}", err.message);
    click(cx, "git-amend");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.amend));
    let staged = view.read_with(cx, |v, _| {
        v.panels.workbench.status().map(|s| s.staged.len())
    });
    assert_eq!(staged, Some(1));
    click(cx, "git-unstage-all");
    assert!(view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .status()
            .is_some_and(|s| s.staged.is_empty())
    }));
}

#[gpui::test]
fn files_and_hunks_stage_and_cmd_enter_commits_with_hooks_reported(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("stage");
    let edited: String = (0..30)
        .map(|i| match i {
            1 => "line 1 top\n".to_owned(),
            27 => "line 27 bottom\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(repo.join("a.txt"), edited).expect("edit");
    std::fs::write(repo.join("new.txt"), "n\n").expect("new");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "git.open_view", &[]).expect("open");
    stage_file_and_hunk(&fixture, &view, cx, &repo);
    commit_with_cmd_enter(&fixture, &view, cx, &repo);
    hook_failure_amend_and_unstage_all(&fixture, &view, cx, &repo);
}

fn confirm_push(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    fixture: &Fixture,
    remote: &Path,
) {
    run(view, cx, "git.push", &[]).expect("preview only");
    let Some(Pending::Push(preview)) = pending(view, cx) else {
        panic!("expected a push preview");
    };
    assert!(preview.set_upstream && preview.commits.len() == 1);
    assert!(bounds("git-push-command").is_some() && bounds("git-confirm").is_some());
    assert!(
        fixture.git(remote, &["for-each-ref"]).is_empty(),
        "nothing pushed before Confirm"
    );
    click(cx, "git-confirm");
    assert!(report(view, cx).ok);
    assert_eq!(fixture.git(remote, &["log", "--format=%s", "main"]), "seed");
}

fn confirm_pull_request(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    fixture.git(repo, &["switch", "-q", "-c", "AB-7-docs"]);
    std::fs::write(repo.join("docs.txt"), "d\n").expect("docs");
    fixture.git(repo, &["add", "-A"]);
    fixture.git(repo, &["commit", "-q", "-m", "Write docs"]);
    fixture.git(repo, &["push", "-q", "-u", "origin", "AB-7-docs"]);
    fixture.git(
        repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/app.git",
        ],
    );
    fixture.fake("gh", "echo https://github.com/acme/app/pull/9");
    run(view, cx, "git.create_pr", &[]).expect("form only");
    let Some(Pending::CreatePr(draft)) = pending(view, cx) else {
        panic!("expected a PR form");
    };
    assert_eq!(draft.title, "AB-7 Write docs");
    assert!(
        fixture.recorded("gh").is_empty(),
        "gh is not run before Confirm"
    );
    cx.simulate_input(" (v2)");
    click(cx, "git-confirm");
    let created = report(view, cx);
    assert!(
        created.ok && created.message.contains("pull/9"),
        "{created:?}"
    );
    assert!(
        fixture
            .recorded("gh")
            .contains("--title\nAB-7 Write docs (v2)\n"),
        "{}",
        fixture.recorded("gh")
    );
}

fn confirm_discard(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, repo: &Path) {
    std::fs::write(repo.join("docs.txt"), "changed\n").expect("dirty");
    view.update(cx, |v, cx| v.reload_git_workbench(cx));
    settle(cx);
    run(view, cx, "git.discard", &[("file", "docs.txt")]).expect("asks");
    assert!(
        matches!(pending(view, cx), Some(Pending::Discard(ref c)) if c[0].kind == ChangeKind::Modified)
    );
    click(cx, "git-pending-cancel");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs.txt")).expect("kept"),
        "changed\n"
    );
    let d = index_of(view, cx, false, "docs.txt");
    click(cx, &format!("git-discard-{d}"));
    click(cx, "git-confirm");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs.txt")).expect("restored"),
        "d\n"
    );
}

#[gpui::test]
fn push_pr_discard_and_drops_only_run_after_an_in_app_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let remote = fixture.sandbox.root_dir().join("origin.git");
    std::fs::create_dir_all(&remote).expect("remote");
    fixture.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = fixture.repo("push");
    fixture.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    confirm_push(&view, cx, &fixture, &remote);
    confirm_pull_request(&fixture, &view, cx, &repo);
    confirm_discard(&view, cx, &repo);
}

fn history_and_branch_from_commit(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    click(cx, "git-tab-history");
    assert!(bounds("git-commit-row-1").is_some());
    click(cx, "git-commit-row-0");
    click(cx, "git-commit-file-0");
    let diff = view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .diff
            .as_ref()
            .and_then(|d| d.patch.clone())
    });
    assert!(
        diff.and_then(Result::ok)
            .is_some_and(|p| p.hunks[0].lines == ["+b"])
    );
    click(cx, "git-branch-from-1");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.branch_start.is_some()));
    cx.simulate_input("topic");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fixture.git(repo, &["branch", "--show-current"]), "topic");
    assert!(
        !repo.join("b.txt").exists(),
        "branched from the first commit"
    );
    std::fs::write(repo.join("t.txt"), "t\n").expect("t");
    fixture.git(repo, &["add", "-A"]);
    fixture.git(repo, &["commit", "-q", "-m", "topic work"]);
    run(view, cx, "git.switch_branch", &[("branch", "main")]).expect("switch");
    assert_eq!(fixture.git(repo, &["branch", "--show-current"]), "main");
}

fn delete_needs_a_second_confirm(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    run(view, cx, "git.delete_branch", &[("name", "topic")]).expect("asks");
    click(cx, "git-confirm");
    assert_eq!(report(view, cx).kind, Some(FailureKind::NotMerged));
    assert!(
        matches!(
            pending(view, cx),
            Some(Pending::DeleteBranch { force: true, .. })
        ),
        "second confirm offers -D"
    );
    click(cx, "git-confirm");
    assert!(fixture.git(repo, &["branch", "--list", "topic"]).is_empty());
}

fn stash_and_drop(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    std::fs::write(repo.join("a.txt"), "wip\n").expect("wip");
    click(cx, "git-tab-stashes");
    click(cx, "git-stash-message");
    cx.simulate_input("half done");
    click(cx, "git-stash-push");
    assert!(fixture.git(repo, &["stash", "list"]).contains("half done"));
    click(cx, "git-stash-drop-0");
    assert!(matches!(pending(view, cx), Some(Pending::DropStash(_))));
    click(cx, "git-confirm");
    assert!(fixture.git(repo, &["stash", "list"]).is_empty());
}

#[gpui::test]
fn branches_history_and_stashes_tabs_drive_real_git(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("tabs");
    std::fs::write(repo.join("b.txt"), "b\n").expect("b");
    fixture.git(&repo, &["add", "-A"]);
    fixture.git(&repo, &["commit", "-q", "-m", "second"]);
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "git.open_view", &[]).expect("open");
    history_and_branch_from_commit(&fixture, &view, cx, &repo);
    delete_needs_a_second_confirm(&fixture, &view, cx, &repo);
    stash_and_drop(&fixture, &view, cx, &repo);
}

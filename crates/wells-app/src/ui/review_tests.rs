use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{
    RuntimePaths, SessionRecord, TEAM_RECORD_SCHEMA_VERSION, TeamRecord, pid_path_for_socket,
};
use wells_protocol::desktop::{
    DesktopCall, DesktopRunActionParams, DesktopSelection, desktop_error_code,
};
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta, TeamRole,
};
use wells_test_harness::{TestSandbox, wait_for_file, write_script};

use super::{HIT_TARGETS, WellsAppView};
use crate::review::{DiffState, ForgeKind, ForgeState};

const RECORD_ARGS: &str = "printf '%s\\n' \"$@\" > \"${0%/*}/$(/usr/bin/basename \"$0\").args\"";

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
        wait_for_file(
            &self.bin().join(format!("{name}.args")),
            Duration::from_secs(5),
        )
        .expect("recorded args")
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        let output = self
            .sandbox
            .git_command(dir)
            .expect("git command")
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.sandbox.root_dir().join(name);
        std::fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").expect("a");
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "-q", "-m", "seed"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").expect("edit");
        std::fs::write(repo.join("new.txt"), "hello\n").expect("new");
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
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.enable_layout_profiles(Some(dir), cx);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1400.0), px(900.0)));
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
    for _ in 0..3 {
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

fn file_index(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, path: &str) -> usize {
    view.read_with(cx, |v, _| match &v.panels.git.state {
        Some(crate::panels::GitPanelState::Changes { changes, .. }) => {
            changes.files.iter().position(|f| f.path == path)
        }
        _ => None,
    })
    .unwrap_or_else(|| panic!("{path} is not listed"))
}

#[gpui::test]
fn cmd_shift_e_opens_the_folder_in_the_editor_and_shows_its_changes(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("app");
    fixture.fake("code", "exit 0");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    assert!(bounds("dock-panel-git").is_none());

    cx.simulate_keystrokes("cmd-shift-e");
    settle(cx);
    assert_eq!(fixture.recorded("code").trim(), repo.display().to_string());
    let banner = view.read_with(cx, |v, _| v.state.status_banner.clone());
    assert!(banner.unwrap_or_default().contains("in VS Code"));
    assert!(bounds("dock-panel-git").is_some());
    assert!(bounds("git-source").is_some() && bounds("git-branch").is_some());
    file_index(&view, cx, "a.txt");
    file_index(&view, cx, "new.txt");
    let forge = view.read_with(cx, |v, _| v.panels.review.repo.forge.clone());
    assert_eq!(forge, Some(ForgeState::NoRemote));
    assert!(bounds("git-pr-note").is_some());
    assert_eq!(selection(&view, cx).git_branch.as_deref(), Some("main"));

    let err =
        run(&view, cx, "git.open_in_editor", &[("path", "/no/such/dir")]).expect_err("missing");
    assert_eq!(err.code, desktop_error_code::ACTION_FAILED);
    assert!(err.message.contains("does not exist"), "{}", err.message);
}

#[gpui::test]
fn clicking_a_changed_file_shows_its_bounded_diff(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("diffs");
    let big: String = (0..3000).map(|i| format!("row {i}\n")).collect();
    std::fs::write(repo.join("big.txt"), big).expect("big");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "panel.focus", &[("panel", "git")]).expect("focus git");

    let index = file_index(&view, cx, "a.txt");
    click(cx, &format!("git-file-{index}"));
    assert!(bounds("git-diff-body").is_some() && bounds("git-diff-header").is_some());
    let Some(DiffState::Diff(diff)) = view.read_with(cx, |v, _| v.panels.review.diff.state.clone())
    else {
        panic!("expected a diff");
    };
    assert_eq!((diff.added, diff.removed), (1, 0));
    assert!(diff.lines.iter().any(|l| l.text == "+two"));

    run(&view, cx, "git.show_diff", &[("file", "big.txt")]).expect("big diff");
    let Some(DiffState::Diff(diff)) = view.read_with(cx, |v, _| v.panels.review.diff.state.clone())
    else {
        panic!("expected the untracked diff");
    };
    assert_eq!(diff.lines.len(), crate::review::DIFF_MAX_LINES);
    assert!(diff.hidden() > 2000 && diff.added == 3000);

    let err = run(&view, cx, "git.show_diff", &[("file", "nope.txt")]).expect_err("unknown");
    assert!(
        err.message.contains("not among the listed changes"),
        "{}",
        err.message
    );
    click(cx, "git-diff-close");
    assert!(bounds("git-diff-body").is_none());
    assert!(view.read_with(cx, |v, _| v.panels.review.diff.selected.is_none()));
}

#[gpui::test]
fn pr_status_uses_gh_read_only_and_explains_missing_login(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("hub");
    fixture.git(
        &repo,
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "panel.focus", &[("panel", "git")]).expect("focus");
    let forge = view.read_with(cx, |v, _| v.panels.review.repo.forge.clone());
    assert_eq!(forge, Some(ForgeState::CliMissing(ForgeKind::GitHub)));
    let err = run(&view, cx, "git.open_pr", &[]).expect_err("no gh");
    assert!(
        err.message.contains("Install the `gh` CLI"),
        "{}",
        err.message
    );

    fixture.fake(
        "gh",
        "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
    );
    view.update(cx, |v, _| v.force_review_refresh());
    settle(cx);
    let review = selection(&view, cx).review.unwrap_or_default();
    assert!(
        review.contains("not logged in") && review.contains("gh auth login"),
        "{review}"
    );

    let json = r#"{"number":12,"title":"Review","state":"OPEN","isDraft":false,"url":"https://github.com/o/r/pull/12","statusCheckRollup":[{"status":"COMPLETED","conclusion":"FAILURE"},{"status":"COMPLETED","conclusion":"SUCCESS"}]}"#;
    fixture.fake("gh", &format!("echo '{json}'"));
    fixture.fake("open", "exit 0");
    view.update(cx, |v, _| v.force_review_refresh());
    settle(cx);
    assert_eq!(
        selection(&view, cx).review.as_deref(),
        Some("PR #12 open · CI failing (1 of 2)")
    );
    let gh_args = fixture.recorded("gh");
    assert!(gh_args.starts_with("pr\nview\n--json"), "{gh_args}");
    click(cx, "git-pr");
    assert_eq!(
        fixture.recorded("open").trim(),
        "https://github.com/o/r/pull/12"
    );
    for forbidden in ["push", "create", "merge"] {
        assert!(!gh_args.contains(forbidden), "{gh_args}");
    }
}

fn team_member(id: &str, cwd: &str) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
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
            team_id: Some("team-r".to_owned()),
            team_name: Some("Review Team".to_owned()),
            role: TeamRole::Lead,
            ..SessionMeta::default()
        },
    }
}

fn diverged_repo(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.root_dir();
    let remote = root.join("remote.git");
    std::fs::create_dir_all(&remote).expect("remote");
    fixture.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = fixture.repo("tracked");
    fixture.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    fixture.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    fixture.git(&repo, &["commit", "-q", "-am", "c2"]);
    fixture.git(&repo, &["push", "-q", "origin", "main"]);
    fixture.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    for name in ["c3", "c4"] {
        std::fs::write(repo.join(format!("{name}.txt")), name).expect("file");
        fixture.git(&repo, &["add", "-A"]);
        fixture.git(&repo, &["commit", "-q", "-m", name]);
    }
    repo
}

#[gpui::test]
fn sidebar_team_rows_show_branch_with_ahead_and_behind(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = diverged_repo(&fixture);
    let cwd = repo.display().to_string();
    let (view, cx) = fixture.open(cx);
    let member = team_member("s-review", &cwd);
    let team = TeamRecord {
        schema_version: TEAM_RECORD_SCHEMA_VERSION,
        team_id: "team-r".to_owned(),
        name: "Review Team".to_owned(),
        lead_session_id: Some(SessionId::new("s-review")),
        member_session_ids: vec![SessionId::new("s-review")],
        cwd: cwd.clone(),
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
    assert!(
        bounds("team-branch-team-r").is_some(),
        "branch label is drawn"
    );
    let label = view.read_with(cx, |v, _| v.team_branch(Some(&cwd)).map(|b| b.label()));
    assert_eq!(label.as_deref(), Some("main ↑2 ↓1"));
    let tracking = view.read_with(cx, |v, _| v.team_branch(Some(&cwd)).map(|b| b.tracking()));
    assert_eq!(tracking.as_deref(), Some("2 ahead, 1 behind origin/main"));
}

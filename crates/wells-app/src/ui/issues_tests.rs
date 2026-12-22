use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::jira::{JiraConfig, JiraFlavor, Keychain, save_config};
use wells_core::{
    RuntimePaths, SessionRecord, TEAM_RECORD_SCHEMA_VERSION, TeamRecord, pid_path_for_socket,
};
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams, DesktopSelection};
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta, TeamRole,
};
use wells_test_harness::{
    FAKE_JIRA_TOKEN, FakeJira, JiraKnobs, TestSandbox, wait_for_file, write_fake_security,
    write_script,
};

use super::{HIT_TARGETS, WellsAppView};
use crate::backend::LaunchDestination;

struct Fixture {
    sandbox: TestSandbox,
    jira: FakeJira,
}

impl Fixture {
    fn new() -> Self {
        let jira = FakeJira::start().expect("fake jira");
        jira.set_knobs(JiraKnobs {
            expected_auth: Some(format!("Bearer {FAKE_JIRA_TOKEN}")),
            ..JiraKnobs::default()
        });
        Self {
            sandbox: TestSandbox::new().expect("sandbox"),
            jira,
        }
    }

    fn bin(&self) -> PathBuf {
        self.sandbox.state_dir().join("review-bin")
    }

    fn login(&self) {
        let security = write_fake_security(&self.bin()).expect("security");
        let config = JiraConfig::new(&self.jira.base_url(), Some(JiraFlavor::DataCenter), None)
            .expect("config");
        save_config(&self.sandbox.state_dir().join("jira-config"), &config).expect("save");
        Keychain::with_program(security)
            .store(&config.keychain_account(), FAKE_JIRA_TOKEN)
            .expect("store");
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        let out = self
            .sandbox
            .git_command(dir)
            .expect("git")
            .args(args)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn repo(&self) -> PathBuf {
        let repo = self.sandbox.root_dir().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").expect("a");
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

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    settle(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), gpui::Modifiers::none());
    settle(cx);
}

fn type_text(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    settle(cx);
}

fn keys(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| match &v.panels.issues.list {
        Some(Ok(list)) => list.iter().map(|i| i.key.clone()).collect(),
        Some(Err(err)) => vec![format!("error: {err}")],
        None => Vec::new(),
    })
}

fn notice(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| {
        v.panels
            .issues
            .notice
            .clone()
            .map(|n| n.0)
            .unwrap_or_default()
    })
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    id: &str,
    params: &[(&str, &str)],
) -> Result<serde_json::Value, wells_protocol::JsonRpcError> {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: id.to_owned(),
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

#[gpui::test]
fn cmd_shift_j_lists_my_open_issues_and_searches(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.login();
    let (view, cx) = fixture.open(cx);
    cx.simulate_keystrokes("cmd-shift-j");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.panels.issues.open),
        "picker is open"
    );
    assert!(bounds("issues-search").is_some());
    assert_eq!(keys(&view, cx), ["AB-1"]);
    assert!(selection(&view, cx).overlays.contains(&"issues".to_owned()));
    assert!(bounds("issues-detail-description").is_some());

    type_text(cx, "dark");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(keys(&view, cx), ["AB-2"]);
    for _ in 0..4 {
        cx.simulate_keystrokes("backspace");
    }
    type_text(cx, "ab-3");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(keys(&view, cx), ["AB-3"]);
    let search = fixture
        .jira
        .requests()
        .into_iter()
        .rfind(|r| r.path() == "/rest/api/2/search")
        .expect("search");
    assert_eq!(search.query("jql").as_deref(), Some("key = AB-3"));
    assert!(fixture.jira.writes().is_empty(), "browsing never writes");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(bounds("issues-search").is_none());
}

#[gpui::test]
fn missing_login_and_rejected_tokens_are_grey_states(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    run(&view, cx, "issues.open", &[]).expect("open");
    assert!(
        keys(&view, cx)[0].contains("Jira is not set up"),
        "{:?}",
        keys(&view, cx)
    );
    assert!(bounds("issues-state").is_some());

    fixture.login();
    fixture.jira.set_knobs(JiraKnobs {
        expected_auth: Some("Bearer other".to_owned()),
        ..JiraKnobs::default()
    });
    run(&view, cx, "issues.open", &[]).expect("reopen");
    assert!(
        keys(&view, cx)[0].contains("rejected the login (401)"),
        "{:?}",
        keys(&view, cx)
    );
}

#[gpui::test]
fn writes_need_a_confirm_click_and_are_sent_once(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.login();
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        v.panels.issues.env.timeout = Duration::from_secs(1)
    });
    run(&view, cx, "issues.open", &[("query", "AB-2")]).expect("open");
    click(cx, "issues-assign");
    assert!(bounds("issues-preview").is_some());
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        fixture.jira.writes().is_empty(),
        "nothing is sent before Confirm"
    );
    click(cx, "issues-confirm");
    assert_eq!(fixture.jira.writes().len(), 1);
    assert!(
        notice(&view, cx).starts_with("Sent: Assign AB-2"),
        "{}",
        notice(&view, cx)
    );
    let assignee = fixture
        .jira
        .issue("AB-2")
        .and_then(|i| i.pointer("/fields/assignee/displayName").cloned());
    assert_eq!(assignee, Some(serde_json::json!("Ada Lovelace")));

    fixture.jira.set_knobs(JiraKnobs {
        expected_auth: Some(format!("Bearer {FAKE_JIRA_TOKEN}")),
        comment_delay: Duration::from_millis(1500),
        ..JiraKnobs::default()
    });
    click(cx, "issues-comment");
    type_text(cx, "Looking into it");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(fixture.jira.comments("AB-2").is_empty(), "preview only");
    click(cx, "issues-confirm");
    assert!(
        notice(&view, cx).contains("Confirm again to retry"),
        "{}",
        notice(&view, cx)
    );
    assert!(
        bounds("issues-preview").is_some(),
        "the uncertain preview stays"
    );
    click(cx, "issues-confirm");
    assert_eq!(
        fixture.jira.comments("AB-2").len(),
        1,
        "a retried confirm is not posted twice"
    );
    assert!(
        notice(&view, cx).contains("not sent again"),
        "{}",
        notice(&view, cx)
    );
    let comment = &fixture.jira.comments("AB-2")[0];
    assert_eq!(comment["body"], "Looking into it");
    assert_eq!(comment["properties"][0]["key"], "wells.dedup");

    fixture.jira.set_knobs(JiraKnobs {
        deny_writes: true,
        ..JiraKnobs::default()
    });
    click(cx, "issues-transitions");
    click(cx, "issues-transition-0");
    click(cx, "issues-confirm");
    assert!(
        notice(&view, cx).contains("Permission denied by Jira (403): You do not have permission"),
        "{}",
        notice(&view, cx)
    );
    assert_eq!(
        fixture
            .jira
            .issue("AB-2")
            .and_then(|i| i.pointer("/fields/status/name").cloned()),
        Some(serde_json::json!("To Do"))
    );
}

#[gpui::test]
fn start_creates_the_issue_worktree_and_launches_the_agent(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.login();
    let repo = fixture.repo();
    let templates = repo.join(".wells").join("templates");
    std::fs::create_dir_all(&templates).expect("templates");
    std::fs::write(
        templates.join("issue.md"),
        "---\ncommand: [\"/usr/bin/true\"]\n---\n",
    )
    .expect("template");
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        v.state.layout.spaces[0].default_cwd = Some(repo.display().to_string());
        v.state.daemon_connected = true;
    });
    run(&view, cx, "issues.open", &[]).expect("open");
    click(cx, "issues-start");
    let tree = repo.join(".worktrees").join("AB-1-fix-login-crash");
    assert!(tree.join("a.txt").is_file(), "worktree checked out");
    let request = view
        .read_with(cx, |v, _| v.panels.issues.last_start.clone())
        .expect("launched");
    assert_eq!(
        std::fs::canonicalize(&request.cwd).ok(),
        std::fs::canonicalize(&tree).ok()
    );
    assert_eq!(
        request.destination,
        LaunchDestination::NewTeam("AB-1".to_owned())
    );
    assert_eq!(
        request.command[0], "/usr/bin/true",
        "tests never launch a real agent"
    );
    let message = request.command.last().cloned().unwrap_or_default();
    assert!(
        message.starts_with("Work on Jira issue AB-1: Fix login crash\nIssue: http://"),
        "{message}"
    );
    assert!(message.contains("Details for AB-1."), "{message}");
    assert!(
        bounds("issues-modal").is_none(),
        "picker closes after a start"
    );
    assert!(
        fixture.jira.writes().is_empty(),
        "starting work never writes to Jira"
    );

    let err = run(&view, cx, "issues.start", &[("key", "not a key")]).expect_err("bad key");
    assert!(err.message.contains("Jira issue key"), "{}", err.message);
    run(&view, cx, "issues.start", &[("key", "ab-2")]).expect("start by key");
    assert!(repo.join(".worktrees").join("AB-2-add-dark-mode").is_dir());
}

fn member(cwd: &str) -> SessionInfo {
    SessionInfo {
        id: SessionId::new("s-issue"),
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
            team_id: Some("team-i".to_owned()),
            team_name: Some("AB-1".to_owned()),
            role: TeamRole::Lead,
            ..SessionMeta::default()
        },
    }
}

#[gpui::test]
fn team_header_shows_the_branch_issue_and_opens_it(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.login();
    write_script(
        &fixture.bin(),
        "open",
        "printf '%s\\n' \"$@\" > \"${0%/*}/open.args\"",
    )
    .expect("open");
    let repo = fixture.repo();
    fixture.git(&repo, &["checkout", "-q", "-b", "feature/AB-1-fix-login"]);
    let cwd = repo.display().to_string();
    let (view, cx) = fixture.open(cx);
    let session = member(&cwd);
    let team = TeamRecord {
        schema_version: TEAM_RECORD_SCHEMA_VERSION,
        team_id: "team-i".to_owned(),
        name: "AB-1".to_owned(),
        lead_session_id: Some(SessionId::new("s-issue")),
        member_session_ids: vec![SessionId::new("s-issue")],
        cwd: cwd.clone(),
        created_at_ms: 1_000,
        archived_at_ms: None,
        notes: None,
    };
    view.update(cx, |v, _| {
        v.state.daemon_connected = true;
        v.state.layout.spaces[0].default_cwd = Some(cwd.clone());
        let record = SessionRecord::from_spawn(&session, session.created_at_ms);
        v.state.apply_sessions(vec![session]);
        v.state.history.apply_loaded(vec![record], vec![team]);
    });
    settle(cx);
    settle(cx);
    let label = view.read_with(cx, |v, _| v.linked_issue("AB-1").cloned());
    assert_eq!(
        label.and_then(Result::ok).map(|i| i.label()).as_deref(),
        Some("AB-1 · Fix login crash · In Progress")
    );
    assert_eq!(
        selection(&view, cx).issue.as_deref(),
        Some("AB-1 · Fix login crash · In Progress")
    );
    click(cx, "team-issue-team-i");
    let opened =
        wait_for_file(&fixture.bin().join("open.args"), Duration::from_secs(5)).expect("open args");
    assert_eq!(
        opened.trim(),
        format!("{}/browse/AB-1", fixture.jira.base_url())
    );
    let err =
        run(&view, cx, "issues.open_in_browser", &[("key", "AB-1/../x")]).expect_err("bad key");
    assert!(
        err.message.contains("not a Jira issue key"),
        "{}",
        err.message
    );
}

#[gpui::test]
fn start_with_workflow_prefills_the_issue_in_the_launcher(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.login();
    let repo = fixture.repo();
    let root = fixture.sandbox.root_dir().to_path_buf();
    let env = wells_core::skills::SkillsEnv {
        home: root.join("home"),
        personal_dir: root.join("config/skills"),
        config_path: root.join("config/skills.json"),
        state_dir: fixture.sandbox.state_dir().join("skills"),
    };
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        v.state.layout.spaces[0].default_cwd = Some(repo.display().to_string());
        v.state.daemon_connected = true;
        v.skills.env = Some(env);
    });
    run(&view, cx, "issues.open", &[]).expect("open");
    click(cx, "issues-start-workflow");
    view.read_with(cx, |v, _| {
        assert!(v.launcher.open, "launcher opened");
        let form = v.launcher.workflow.as_ref().expect("workflow mode");
        assert_eq!(
            form.entry().map(|e| e.source.name.as_str()),
            Some("wells-issue-to-pr")
        );
        assert_eq!(form.values.get("issue").map(String::as_str), Some("AB-1"));
        assert!(v.launcher.last_workflow_launch.is_none());
    });
    assert!(
        !repo.join(".worktrees").exists(),
        "prefilling creates no worktree"
    );
    assert!(fixture.jira.writes().is_empty());
}

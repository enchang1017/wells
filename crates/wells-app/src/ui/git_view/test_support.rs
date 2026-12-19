//! Shared fixtures for the headless Git view tests.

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

const RECORD_ARGS: &str = "printf '%s\\n' \"$@\" >> \"${0%/*}/$(/usr/bin/basename \"$0\").args\"";

pub(super) struct Fixture {
    pub(super) sandbox: TestSandbox,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self {
            sandbox: TestSandbox::new().expect("sandbox"),
        }
    }

    pub(super) fn bin(&self) -> PathBuf {
        self.sandbox.state_dir().join("review-bin")
    }

    pub(super) fn fake(&self, name: &str, body: &str) {
        write_script(&self.bin(), name, &format!("{RECORD_ARGS}\n{body}")).expect(name);
    }

    pub(super) fn recorded(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin().join(format!("{name}.args"))).unwrap_or_default()
    }

    pub(super) fn git(&self, dir: &Path, args: &[&str]) -> String {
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

    pub(super) fn repo(&self, name: &str) -> PathBuf {
        let repo = self.sandbox.root_dir().join(name);
        std::fs::create_dir_all(&repo).expect("repo");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        let body: String = (0..30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(repo.join("a.txt"), body).expect("a");
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "-q", "-m", "seed"]);
        repo
    }

    pub(super) fn open<'a>(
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

pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

pub(super) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        draw(cx);
        cx.run_until_parked();
    }
    draw(cx);
}

pub(super) fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), gpui::Modifiers::none());
    settle(cx);
}

pub(super) fn run(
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

pub(super) fn selection(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
) -> DesktopSelection {
    let value = view
        .update_in(cx, |v, window, cx| {
            v.answer_desktop_call(&DesktopCall::State, window, cx)
        })
        .expect("state");
    serde_json::from_value(value).expect("selection")
}

pub(super) fn use_folder(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, dir: &Path) {
    view.update(cx, |v, _| {
        v.state.layout.spaces[0].default_cwd = Some(dir.display().to_string());
    });
}

pub(super) fn index_of(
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

pub(super) fn report(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
) -> crate::review::OpReport {
    view.read_with(cx, |v, _| v.panels.workbench.report.clone())
        .expect("an operation report")
}

pub(super) fn pending(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<Pending> {
    view.read_with(cx, |v, _| v.panels.workbench.pending.clone())
}

pub(super) fn add_team(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, cwd: &str) {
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

pub(super) fn right_click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_event(gpui::MouseDownEvent {
        position: target.center(),
        button: gpui::MouseButton::Right,
        modifiers: gpui::Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    settle(cx);
}

pub(super) fn drag(cx: &mut VisualTestContext, selector: &str, dx: f32) {
    draw(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    let start = target.center();
    let end = gpui::point(start.x + px(dx), start.y);
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
    settle(cx);
}

pub(super) fn row_of(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    subject: &str,
) -> usize {
    view.read_with(cx, |v, _| {
        let log = v.panels.workbench.log()?;
        let index = log.commits.iter().position(|c| c.subject == subject)?;
        Some(index + usize::from(log.wip))
    })
    .unwrap_or_else(|| panic!("{subject} is not in the graph"))
}

pub(super) fn menu_entry(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    label: &str,
) -> String {
    let index = view
        .read_with(cx, |v, _| {
            let menu = v.panels.workbench.menu.as_ref()?;
            crate::review::menu_items(&menu.target)
                .iter()
                .position(|item| item.label == label)
        })
        .unwrap_or_else(|| panic!("no open menu entry `{label}`"));
    format!("git-menu-{index}")
}

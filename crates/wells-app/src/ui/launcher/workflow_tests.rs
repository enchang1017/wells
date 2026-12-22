use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::skills::SkillsEnv;
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::AgentKind;
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams};
use wells_test_harness::TestSandbox;

use crate::backend::LaunchDestination;
use crate::ui::{HIT_TARGETS, WellsAppView};

const SKILL: &str =
    "---\nname: demo\ndescription: Demo flow\n---\n\n# Demo lead\n\nLead the demo for <team>.\n";
const WORKFLOW: &str = r#"{"schema":1,"title":"Demo flow","recipe":"team.json",
  "inputs":[{"name":"task","required":true,"description":"What to do"},
            {"name":"helper","default":"codex","choices":["codex","claude"]}]}"#;
const TEAM: &str = r#"{"name":"demo-{{slug}}",
  "lead":{"agent":"claude","name":"lead","command":["/usr/bin/true"],"task":"{{task}}"},
  "workers":[{"agent":"{{helper}}","name":"helper","command":["/usr/bin/true"],"template":"helper","task":"Help: {{task}}"}]}"#;

struct Fixture {
    sandbox: TestSandbox,
    env: SkillsEnv,
    repo: PathBuf,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        let env = SkillsEnv {
            home: root.join("home"),
            personal_dir: root.join("config/skills"),
            config_path: root.join("config/skills.json"),
            state_dir: sandbox.state_dir().join("skills"),
        };
        let demo = env.personal_dir.join("demo");
        write(&demo.join("SKILL.md"), SKILL);
        write(&demo.join("workflow.json"), WORKFLOW);
        write(&demo.join("team.json"), TEAM);
        write(&demo.join("templates/helper.md"), "Helper body.\n");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        Self { sandbox, env, repo }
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
        let env = self.env.clone();
        let repo = self.repo.display().to_string();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.skills.env = Some(env);
            view.state.layout.active_space_mut().default_cwd = Some(repo);
            view.state.daemon_connected = true;
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1400.0), px(1600.0)));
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

fn workflow_index(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, name: &str) -> usize {
    view.read_with(cx, |v, _| {
        let form = v.launcher.workflow.as_ref().expect("workflow mode");
        form.entries
            .iter()
            .position(|e| e.source.name == name)
            .unwrap_or_else(|| panic!("{name} is not listed"))
    })
}

fn start_enabled(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |v, _| v.workflow_start_blocker().is_none())
}

fn preview(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        let form = v.launcher.workflow.as_ref().expect("form");
        match &form.preview {
            Some(Ok(plan)) => super::workflow_view::preview_lines(plan, None)
                .into_iter()
                .map(|(line, _)| line)
                .collect(),
            other => vec![format!("{other:?}")],
        }
    })
}

#[gpui::test]
fn launcher_lists_workflows_and_starts_one_with_fake_clis(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        v.open_launcher(None);
        v.launcher.installed_agents =
            Some([AgentKind::Claude, AgentKind::Codex, AgentKind::Shell].into());
    });
    settle(cx);
    click(cx, "launcher-mode-workflow");
    let names: Vec<String> = view.read_with(cx, |v, _| {
        let form = v.launcher.workflow.as_ref().expect("form");
        form.entries.iter().map(|e| e.source.name.clone()).collect()
    });
    for name in [
        "wells-parallel",
        "wells-write-review",
        "wells-bug-hunt",
        "wells-issue-to-pr",
        "demo",
    ] {
        assert!(
            names.iter().any(|n| n == name),
            "{name} missing from {names:?}"
        );
    }
    let demo = workflow_index(&view, cx, "demo");
    click(cx, &format!("launcher-workflow-{demo}"));
    assert!(bounds("launcher-workflow-input-task").is_some());
    assert!(bounds("launcher-workflow-input-helper-claude").is_some());
    assert!(!start_enabled(&view, cx), "task is required");

    click(cx, "launcher-workflow-input-task");
    cx.simulate_input("Ship it");
    settle(cx);
    click(cx, "launcher-workflow-input-helper-claude");
    assert!(start_enabled(&view, cx));
    let lines = preview(&view, cx);
    assert_eq!(lines[0], "Team demo-ship-it");
    assert!(lines.iter().any(|l| l == "Lead lead · claude"), "{lines:?}");
    assert!(
        lines.iter().any(|l| l == "Worker helper · claude"),
        "{lines:?}"
    );

    click(cx, "launcher-workflow-start");
    let request = view
        .read_with(cx, |v, _| v.launcher.last_workflow_launch.clone())
        .expect("launched");
    assert_eq!(
        request.destination,
        LaunchDestination::NewTeam("demo-ship-it".to_owned())
    );
    assert_eq!(
        request.command[0], "/usr/bin/true",
        "only fake CLIs run in tests"
    );
    let message = request.command.last().cloned().unwrap_or_default();
    assert!(
        message.starts_with("# Demo lead\n\nLead the demo for demo-ship-it."),
        "{message}"
    );
    assert!(message.contains("## Task\nShip it"), "{message}");
    let extras = request.extras.expect("extras");
    assert_eq!(extras.labels["wells.workflow"], "demo");
    assert_eq!(extras.workers.len(), 1);
    assert_eq!(extras.workers[0].command[0], "/usr/bin/true");
    assert_eq!(
        extras.workers[0].command.last().map(String::as_str),
        Some("Helper body.\n\nHelp: Ship it")
    );
}

#[gpui::test]
fn workflow_open_action_prefills_without_starting(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    run(
        &view,
        cx,
        "workflow.open",
        &[
            ("name", "wells-write-review"),
            ("input.task", "Add retry"),
            ("input.reviewer", "claude"),
        ],
    )
    .expect("open");
    view.read_with(cx, |v, _| {
        assert!(v.launcher.open);
        let form = v.launcher.workflow.as_ref().expect("workflow mode");
        assert_eq!(
            form.entry().map(|e| e.source.name.as_str()),
            Some("wells-write-review")
        );
        assert_eq!(form.values["task"], "Add retry");
        assert_eq!(form.values["reviewer"], "claude");
        assert_eq!(form.values["max_rounds"], "3");
        assert!(
            v.launcher.last_workflow_launch.is_none(),
            "opening never starts a session"
        );
        assert!(v.state.sessions.is_empty());
    });
    let err = run(&view, cx, "workflow.open", &[("colour", "red")]).expect_err("unknown param");
    assert!(err.message.contains("unknown parameter"), "{}", err.message);
}

#[gpui::test]
fn untrusted_project_workflow_cannot_start(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let project = fixture.repo.join(".wells/skills/triage");
    write(&project.join("SKILL.md"), &SKILL.replace("demo", "triage"));
    write(&project.join("workflow.json"), WORKFLOW);
    write(&project.join("team.json"), TEAM);
    let (view, cx) = fixture.open(cx);
    run(
        &view,
        cx,
        "workflow.open",
        &[("name", "triage"), ("input.task", "x")],
    )
    .expect("open");
    let blocker = view.read_with(cx, |v, _| v.workflow_start_blocker());
    assert!(
        blocker.unwrap_or_default().contains("Trust triage"),
        "untrusted blocks Start"
    );
}

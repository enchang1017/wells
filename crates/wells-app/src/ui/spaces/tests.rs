use std::fs;
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use wells_core::{CompatibilityStatus, LoginOutcome};
use wells_test_harness::TestSandbox;

use super::super::{HIT_TARGETS, WellsAppView};
use super::SpaceModalField;
use super::test_support::{click, draw, open_view, register, sandbox_paths, settle};
use crate::machines::MachineState;
use crate::machines::fake::FakeMachineOps;
use crate::machines::registry::load_registered;
use crate::remote::LinkStatus;

fn remote_fake() -> Arc<FakeMachineOps> {
    Arc::new(FakeMachineOps::new(
        "/home/dev",
        &[
            ("/home/dev", &["src", "data"]),
            ("/home/dev/src", &["wells", "tools"]),
        ],
    ))
}

fn input(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.space_modal.default_cwd.clone())
}

fn visible(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        let input = v.space_modal.default_cwd.clone();
        v.space_modal
            .folder
            .visible(&input)
            .into_iter()
            .map(str::to_owned)
            .collect()
    })
}

fn pick_gpu(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| v.open_create_space_modal(cx));
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        view.read_with(cx, |v, _| v.space_modal.focus),
        SpaceModalField::Machine
    );
    draw(cx);
    cx.simulate_keystrokes("down enter");
    settle(cx);
}

fn create_offline_remote_space(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, _| {
        let fields = v.resolve_new_space_fields().expect("fields");
        assert_eq!(
            fields,
            (
                String::new(),
                Some("gpu".to_owned()),
                Some("/home/dev/src/wells".to_owned())
            )
        );
        v.remote.set_status_for_test(
            "gpu",
            LinkStatus::unavailable("test keeps the link offline"),
        );
        v.submit_space_modal();
        assert!(!v.space_modal.open);
        let space = v.state.layout.active_space();
        assert_eq!(space.machine.as_deref(), Some("gpu"));
        assert_eq!(space.default_cwd.as_deref(), Some("/home/dev/src/wells"));
        assert_eq!(space.display_name(), "wells");
        let id = space.id.clone();
        let _ = v.state.layout.delete_space(&id);
        v.reconcile_remote_links();
    });
}

#[gpui::test]
fn remote_space_picks_the_machine_browses_home_and_creates(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = remote_fake();
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    pick_gpu(&view, cx);

    view.read_with(cx, |v, _| {
        assert_eq!(v.space_modal.machine, "gpu");
        assert_eq!(v.space_modal.focus, SpaceModalField::Cwd);
        assert_eq!(
            v.machines.states.get("gpu"),
            Some(&MachineState::Ready { note: None })
        );
        assert_eq!(v.space_modal.folder.home(), Some("/home/dev"));
    });
    assert_eq!(visible(&view, cx), ["data", "src"]);
    let calls = fake.calls();
    for expected in ["login gpu", "list gpu ", "compat gpu"] {
        assert!(calls.contains(&expected.to_owned()), "{calls:?}");
    }

    cx.simulate_keystrokes("down down enter");
    assert_eq!(input(&view, cx), "~/src/");
    settle(cx);
    assert_eq!(visible(&view, cx), ["tools", "wells"]);
    assert!(fake.calls().contains(&"list gpu /home/dev/src".to_owned()));

    cx.simulate_keystrokes("w tab");
    assert_eq!(input(&view, cx), "~/src/wells/");
    settle(cx);
    cx.simulate_keystrokes("backspace");
    assert_eq!(input(&view, cx), "~/src/");
    cx.simulate_keystrokes("w tab");
    settle(cx);

    create_offline_remote_space(&view, cx);
}

#[gpui::test]
fn a_machine_without_wells_shows_the_next_step_and_blocks_create(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = remote_fake();
    fake.set_compat(CompatibilityStatus::RemoteDaemonOffline, None);
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    pick_gpu(&view, cx);
    draw(cx);

    assert_eq!(
        visible(&view, cx),
        ["data", "src"],
        "browsing works without Wells"
    );
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        let error = v.space_modal.error.clone().expect("blocked");
        assert!(
            error.contains("Install Wells on dev@gpu.example.com"),
            "{error}"
        );
        assert!(error.contains("`wells machine upgrade gpu`"), "{error}");
        assert!(v.space_modal.open);
        assert_eq!(v.state.layout.spaces.len(), 1);
    });
}

#[gpui::test]
fn sign_in_problems_explain_how_to_fix_them_and_skip_listing(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = remote_fake();
    fake.set_login(LoginOutcome::AuthRequired {
        message: "Permission denied (publickey).".to_owned(),
    });
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    pick_gpu(&view, cx);
    view.read_with(cx, |v, _| {
        let state = v.machines.states.get("gpu").expect("state");
        assert!(matches!(state, MachineState::AuthRequired { .. }));
        assert!(
            state
                .detail()
                .contains("Run `ssh dev@gpu.example.com` once")
        );
    });
    assert_eq!(fake.calls(), ["login gpu"]);
    cx.simulate_keystrokes("enter");
    assert!(view.read_with(cx, |v, _| v.space_modal.error.is_some()
        && v.space_modal.open));

    fake.set_login(LoginOutcome::Connected {
        tunnel_ready: false,
        daemon_pid: None,
        message: String::new(),
    });
    click(cx, "space-machine-retest");
    settle(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        v.machines.states.get("gpu"),
        Some(MachineState::Ready { .. })
    )));
    assert_eq!(visible(&view, cx), ["data", "src"]);
}

#[gpui::test]
fn add_machine_registers_it_and_starts_the_connection_check(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = remote_fake();
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    view.update(cx, |v, cx| v.open_create_space_modal(cx));
    cx.simulate_keystrokes("shift-tab up enter");
    assert_eq!(
        view.read_with(cx, |v, _| v.space_modal.focus),
        SpaceModalField::AddHost
    );
    draw(cx);
    cx.simulate_keystrokes("1 0 . 0 . 0 . 7 tab 0 tab c i enter");
    let error = view.read_with(cx, |v, _| v.space_modal.add_error.clone());
    assert!(error.is_some_and(|e| e.contains("Port must be")));
    click(cx, "space-add-port");
    cx.simulate_keystrokes("backspace 2 2 2 2 enter");
    settle(cx);

    let machines = load_registered(&sandbox_paths(&sandbox)).expect("registry");
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].alias, "ip-10-0-0-7");
    assert_eq!(machines[0].host, "ci@10.0.0.7");
    assert_eq!(machines[0].port, Some(2222));
    view.read_with(cx, |v, _| {
        assert_eq!(v.space_modal.machine, "ip-10-0-0-7");
        assert!(v.space_modal.add_form.is_none());
    });
    assert!(fake.calls().contains(&"login ip-10-0-0-7".to_owned()));
}

#[gpui::test]
fn ssh_config_hosts_are_offered_and_imported_on_pick(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let config = sandbox.root_dir().join("ssh_config");
    fs::write(&config, "Host lab\n  HostName lab.internal\n  User me\n").expect("config");
    let fake = remote_fake();
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), Some(&config));
    view.update(cx, |v, cx| v.open_create_space_modal(cx));
    let keys: Vec<String> = view.read_with(cx, |v, _| {
        v.space_modal.choices.iter().map(|c| c.key()).collect()
    });
    assert_eq!(keys, ["local", "ssh:lab", "add"]);
    cx.simulate_keystrokes("shift-tab");
    draw(cx);
    click(cx, "space-machine-1");
    settle(cx);
    let machines = load_registered(&sandbox_paths(&sandbox)).expect("registry");
    assert_eq!(machines[0].host, "me@lab.internal");
    view.read_with(cx, |v, _| {
        assert_eq!(v.space_modal.machine, "lab");
        let keys: Vec<String> = v.space_modal.choices.iter().map(|c| c.key()).collect();
        assert_eq!(keys, ["local", "machine:lab", "add"]);
    });
}

#[gpui::test]
fn local_folders_browse_with_arrows_tab_and_backspace(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("home");
    for dir in ["Projects/wells", "Pictures", ".hidden"] {
        fs::create_dir_all(home.join(dir)).expect("dir");
    }
    let fake = Arc::new(FakeMachineOps::new(home.to_str().expect("utf8"), &[]));
    let (view, cx) = open_view(cx, &sandbox, fake, None);
    view.update(cx, |v, cx| v.open_create_space_modal(cx));
    settle(cx);
    assert_eq!(visible(&view, cx), ["Pictures", "Projects"]);
    draw(cx);
    assert!(HIT_TARGETS.with(|t| t.borrow().contains_key("space-folder-1")));

    cx.simulate_keystrokes("down down enter");
    assert_eq!(input(&view, cx), "~/Projects/");
    settle(cx);
    cx.simulate_keystrokes("w tab");
    assert_eq!(input(&view, cx), "~/Projects/wells/");
    cx.simulate_keystrokes("backspace");
    assert_eq!(input(&view, cx), "~/Projects/");
    cx.simulate_keystrokes("w tab");
    settle(cx);
    cx.simulate_keystrokes("enter");

    view.read_with(cx, |v, _| {
        assert!(!v.space_modal.open, "{:?}", v.space_modal.error);
        let space = v.state.layout.active_space();
        let expected = home
            .join("Projects/wells")
            .canonicalize()
            .expect("canonical");
        assert_eq!(space.default_cwd.as_deref(), expected.to_str());
        assert_eq!(space.machine, None);
        assert_eq!(space.display_name(), "wells");
    });
}

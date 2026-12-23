use gpui::{Entity, TestAppContext, VisualTestContext};
use wells_core::{CompatibilityStatus, MachineRegistry, machines_registry_path};
use wells_test_harness::{FakeSsh, TestSandbox};

use super::super::WellsAppView;
use super::test_support::{click, draw, open_view, register, sandbox_paths, settle};
use super::tests::{pick_gpu, remote_fake, visible};
use crate::machines::{MachineState, WellsAction};
use crate::remote::starter::TEST_LINKS_OFF;

#[gpui::test]
fn install_wells_asks_first_shows_progress_and_then_allows_the_space(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = remote_fake();
    fake.set_compat(CompatibilityStatus::RemoteDaemonOffline, None);
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    pick_gpu(&view, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.wells_action_for("gpu")),
        Some(WellsAction::Install)
    );

    click(cx, "space-machine-install");
    let prompt = view.read_with(cx, |v, _| v.install_confirm_text("gpu"));
    let prompt = prompt.expect("asks before installing");
    assert!(
        prompt.contains("gpu") && prompt.contains("~/.local/bin/wells"),
        "{prompt}"
    );
    assert!(
        !fake.calls().iter().any(|c| c.starts_with("install")),
        "nothing installs before the confirmation"
    );

    click(cx, "space-machine-install-confirm");
    settle(cx);
    assert!(fake.calls().contains(&"install gpu start".to_owned()));
    assert_progress_then_ready(&view, cx);
    create_space_on_gpu(&view, cx);
}

fn assert_progress_then_ready(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.read_with(cx, |v, _| {
        let steps = v.machines.install_steps.get("gpu").expect("progress");
        assert_eq!(steps.len(), 3, "{steps:?}");
        assert!(steps[0].contains("Checking the machine"));
        assert!(steps[1].contains("Copying Wells"));
        assert!(steps[2].contains("Checking the connection"));
        assert_eq!(
            v.machines.states.get("gpu"),
            Some(&MachineState::Ready { note: None })
        );
        assert!(v.machines.settings.confirm_install.is_none());
    });
}

fn create_space_on_gpu(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    assert_eq!(visible(view, cx), ["data", "src"]);
    cx.simulate_keystrokes("down down enter");
    settle(cx);
    view.update(cx, |v, _| {
        v.submit_space_modal();
        assert!(!v.space_modal.open, "{:?}", v.space_modal.error);
        let space = v.state.layout.active_space();
        assert_eq!(space.machine.as_deref(), Some("gpu"));
        let id = space.id.clone();
        let _ = v.state.layout.delete_space(&id);
        v.reconcile_remote_links();
    });
}

#[gpui::test]
fn a_failed_install_is_explained_and_can_be_cancelled_without_copying(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = remote_fake();
    fake.set_compat(CompatibilityStatus::RemoteDaemonOffline, None);
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    pick_gpu(&view, cx);

    click(cx, "space-machine-install");
    click(cx, "space-machine-install-cancel");
    assert!(view.read_with(cx, |v, _| v.install_confirm_text("gpu").is_none()));
    assert!(!fake.calls().iter().any(|c| c.starts_with("install")));

    fake.fail_install("The machine runs Linux x86_64. Wells can only install itself on Apple Silicon Macs (Darwin arm64) for now.");
    click(cx, "space-machine-install");
    click(cx, "space-machine-install-confirm");
    settle(cx);
    view.read_with(cx, |v, _| {
        let state = v.machines.states.get("gpu").expect("state");
        assert!(matches!(state, MachineState::Failed { .. }));
        assert!(
            state.detail().contains("Apple Silicon"),
            "{}",
            state.detail()
        );
        assert!(state.create_blocker("gpu").is_some());
    });
    cx.simulate_keystrokes("enter");
    assert!(view.read_with(cx, |v, _| v.space_modal.open));
}

#[gpui::test]
fn a_registered_remote_space_never_spawns_ssh_in_gui_tests(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let ssh = FakeSsh::write(
        &sandbox.root_dir().join("fake"),
        &sandbox.root_dir().join("rh"),
    )
    .expect("fake ssh");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let registry_path = machines_registry_path(&sandbox_paths(&sandbox));
    let mut registry = MachineRegistry::load(&registry_path).expect("registry");
    let config = registry.remove("gpu").expect("gpu");
    let mut armed = config.clone();
    armed.ssh_bin = Some(ssh.bin.to_string_lossy().into_owned());
    registry.add(armed).expect("add");
    registry.save_atomic(&registry_path).expect("save");

    let (view, cx) = open_view(cx, &sandbox, remote_fake(), None);
    view.update(cx, |v, _| {
        let _ = v
            .state
            .layout
            .create_space(String::new(), Some("gpu".to_owned()), None);
        v.reconcile_remote_links();
    });
    settle(cx);
    draw(cx);
    settle(cx);

    view.update(cx, |v, _| {
        let status = v.remote.status("gpu").cloned().expect("link tracked");
        assert_eq!(status.state_name(), "unavailable");
        assert_eq!(status.last_error(), Some(TEST_LINKS_OFF));
        let id = v.state.layout.active_space().id.clone();
        let _ = v.state.layout.delete_space(&id);
        v.reconcile_remote_links();
    });
    assert!(ssh.calls().is_empty(), "{:?}", ssh.calls());
    assert!(!sandbox.state_dir().join("tunnels").exists());
}

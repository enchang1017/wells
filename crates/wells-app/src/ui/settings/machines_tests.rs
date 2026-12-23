use std::fs;
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use wells_core::CompatibilityStatus;
use wells_test_harness::TestSandbox;

use super::super::WellsAppView;
use super::super::spaces::test_support::{click, draw, open_view, register, sandbox_paths, settle};
use super::SettingsSection;
use crate::machines::MachineState;
use crate::machines::fake::FakeMachineOps;
use crate::machines::registry::load_registered;
use crate::remote::LinkStatus;

fn fake() -> Arc<FakeMachineOps> {
    Arc::new(FakeMachineOps::new("/home/dev", &[("/home/dev", &["src"])]))
}

fn aliases(sandbox: &TestSandbox) -> Vec<String> {
    load_registered(&sandbox_paths(sandbox))
        .expect("registry")
        .into_iter()
        .map(|m| m.alias)
        .collect()
}

fn rename_gpu_to_trainer(
    view: &Entity<WellsAppView>,
    fake: &FakeMachineOps,
    sandbox: &TestSandbox,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |v, _| {
        for alias in ["gpu", "trainer"] {
            v.remote
                .set_status_for_test(alias, LinkStatus::unavailable("tests never dial out"));
        }
        let _ = v
            .state
            .layout
            .create_space(String::new(), Some("gpu".to_owned()), None);
    });
    click(cx, "settings-machine-rename-gpu");
    cx.simulate_keystrokes("backspace backspace backspace t r a i n e r enter");
    cx.run_until_parked();
    assert_eq!(aliases(sandbox), ["trainer"]);
    view.update(cx, |v, _| {
        assert!(
            v.settings_open,
            "Enter must not close Settings while renaming"
        );
        let machines: Vec<Option<String>> = v
            .state
            .layout
            .spaces
            .iter()
            .map(|s| s.machine.clone())
            .collect();
        assert!(machines.contains(&Some("trainer".to_owned())));
        assert!(!machines.contains(&Some("gpu".to_owned())));
        let id = v.state.layout.active_space().id.clone();
        let _ = v.state.layout.delete_space(&id);
        v.reconcile_remote_links();
    });
    assert!(fake.calls().contains(&"stop gpu".to_owned()));
}

fn remove_trainer(
    view: &Entity<WellsAppView>,
    fake: &FakeMachineOps,
    sandbox: &TestSandbox,
    cx: &mut VisualTestContext,
) {
    click(cx, "settings-machine-remove-trainer");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.settings_open
        && v.machines.settings.confirm_remove.is_none()));
    click(cx, "settings-machine-remove-trainer");
    click(cx, "settings-machine-remove-confirm");
    cx.run_until_parked();
    assert!(aliases(sandbox).is_empty());
    assert!(fake.calls().contains(&"stop trainer".to_owned()));
    let kills = view.read_with(cx, |v, _| v.sent_kill_targets.borrow().len());
    assert_eq!(kills, 0, "removing a machine never kills its sessions");
}

#[gpui::test]
fn machines_page_tests_renames_and_removes_without_touching_remote_work(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = fake();
    fake.set_compat(CompatibilityStatus::UpgradeRecommended, Some("0.4.0"));
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    view.update(cx, |v, _| {
        v.open_settings_section(SettingsSection::Machines);
        v.refresh_machines();
    });
    click(cx, "settings-machine-test-gpu");
    settle(cx);
    assert!(view.read_with(cx, |v, _| matches!(
        v.machines.states.get("gpu"),
        Some(MachineState::Outdated { .. })
    )));

    rename_gpu_to_trainer(&view, &fake, &sandbox, cx);
    remove_trainer(&view, &fake, &sandbox, cx);
}

#[gpui::test]
fn machines_page_imports_ssh_hosts_and_opens_a_space_on_one(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let config = sandbox.root_dir().join("ssh_config");
    fs::write(
        &config,
        "Host lab\n  HostName lab.internal\n  User me\n  Port 2200\n",
    )
    .expect("config");
    let fake = fake();
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), Some(&config));
    view.update(cx, |v, _| {
        v.open_settings_section(SettingsSection::Machines);
        v.refresh_machines();
    });
    click(cx, "settings-machine-import-lab");
    let machines = load_registered(&sandbox_paths(&sandbox)).expect("registry");
    assert_eq!(machines.len(), 1);
    assert_eq!(
        (machines[0].host.as_str(), machines[0].port),
        ("me@lab.internal", Some(2200))
    );
    draw(cx);

    click(cx, "settings-machine-space-lab");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(!v.settings_open);
        assert!(v.space_modal.open);
        assert_eq!(v.space_modal.machine, "lab");
    });
    assert!(fake.calls().contains(&"login lab".to_owned()));
}

#[gpui::test]
fn machines_page_offers_update_for_an_older_remote_and_reuses_the_install_path(
    cx: &mut TestAppContext,
) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    let fake = fake();
    fake.set_compat(CompatibilityStatus::UpgradeRecommended, Some("0.4.0"));
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    view.update(cx, |v, _| {
        v.open_settings_section(SettingsSection::Machines);
        v.refresh_machines();
    });
    click(cx, "settings-machine-test-gpu");
    settle(cx);

    click(cx, "settings-machine-install-gpu");
    let prompt = view.read_with(cx, |v, _| v.install_confirm_text("gpu"));
    let prompt = prompt.expect("asks first");
    assert!(prompt.contains("restart"), "{prompt}");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.settings_open
        && v.machines.settings.confirm_install.is_none()));
    assert!(!fake.calls().iter().any(|c| c.starts_with("install")));

    click(cx, "settings-machine-install-gpu");
    click(cx, "settings-machine-install-confirm");
    settle(cx);
    assert!(fake.calls().contains(&"install gpu restart".to_owned()));
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.machines.states.get("gpu"),
            Some(&MachineState::Ready { note: None })
        );
        let (error, notice) = v.machines.settings.notice.clone().expect("notice");
        assert!(!error && notice.contains("is running on gpu"), "{notice}");
    });
}

#[gpui::test]
fn opening_machines_checks_space_machines_so_an_older_remote_shows_update(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    register(&sandbox, "dev@gpu.example.com", "gpu");
    register(&sandbox, "dev@idle.example.com", "idle");
    let fake = fake();
    fake.set_compat(CompatibilityStatus::UpgradeRecommended, Some("0.4.0"));
    let (view, cx) = open_view(cx, &sandbox, fake.clone(), None);
    view.update(cx, |v, _| {
        let _ = v
            .state
            .layout
            .create_space(String::new(), Some("gpu".to_owned()), None);
        v.open_settings_section(SettingsSection::General);
    });
    click(cx, "settings-tab-machines");
    settle(cx);
    let calls = fake.calls();
    assert!(calls.contains(&"compat gpu".to_owned()), "{calls:?}");
    assert!(!calls.iter().any(|c| c.ends_with("idle")), "{calls:?}");
    draw(cx);
    click(cx, "settings-machine-install-gpu");
    assert!(view.read_with(cx, |v, _| v.install_confirm_text("gpu").is_some()));
    view.update(cx, |v, _| {
        let id = v.state.layout.active_space().id.clone();
        let _ = v.state.layout.delete_space(&id);
        v.reconcile_remote_links();
    });
}

use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, Modifiers, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::super::{HIT_TARGETS, WellsAppView};
use crate::machines::MachineEnv;
use crate::machines::fake::FakeMachineOps;
use crate::machines::registry::{AddMachineForm, add_from_form};

pub(in crate::ui) fn sandbox_paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

pub(in crate::ui) fn open_view<'a>(
    cx: &'a mut TestAppContext,
    sandbox: &TestSandbox,
    fake: Arc<FakeMachineOps>,
    ssh_config: Option<&std::path::Path>,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = sandbox_paths(sandbox);
    let (view, vcx) =
        cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1280.0), px(900.0)));
    let home = fake.home.clone();
    view.update(vcx, |v, _| {
        v.machines.env = MachineEnv::with_ops(fake, ssh_config, &home);
    });
    (view, vcx)
}

pub(in crate::ui) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
    }
}

pub(in crate::ui) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

pub(in crate::ui) fn click(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let target = HIT_TARGETS
        .with(|targets| targets.borrow().get(selector).copied())
        .unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
}

pub(in crate::ui) fn register(sandbox: &TestSandbox, host: &str, alias: &str) {
    let form = AddMachineForm {
        host: host.to_owned(),
        alias: alias.to_owned(),
        ..AddMachineForm::default()
    };
    add_from_form(&sandbox_paths(sandbox), &form).expect("registered");
}

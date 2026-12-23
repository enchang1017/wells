use gpui::Context;
use tokio::sync::mpsc;
use wells_core::remote_install::InstallStep;
use wells_core::{BINARY_VERSION, CompatibilityReport};

use super::WellsAppView;
use crate::machines::{MachineState, WellsAction};

enum InstallEvent {
    Step(InstallStep),
    Done(Box<Result<CompatibilityReport, String>>),
}

impl WellsAppView {
    pub(super) fn wells_action_for(&self, alias: &str) -> Option<WellsAction> {
        self.machines
            .states
            .get(alias)
            .and_then(MachineState::wells_action)
    }

    pub(super) fn install_confirm_text(&self, alias: &str) -> Option<String> {
        let pending = self.machines.settings.confirm_install.as_deref()?;
        if !pending.eq_ignore_ascii_case(alias) {
            return None;
        }
        let action = self.wells_action_for(alias)?;
        Some(action.confirm_text(alias, BINARY_VERSION))
    }

    pub(super) fn check_space_machines(&mut self, cx: &mut Context<Self>) {
        let used = self.state.layout.remote_aliases();
        let pending: Vec<String> = self
            .machines
            .registered
            .iter()
            .map(|m| m.alias.clone())
            .filter(|alias| used.iter().any(|u| u.eq_ignore_ascii_case(alias)))
            .filter(|alias| !self.machines.states.contains_key(alias))
            .collect();
        for alias in pending {
            self.check_machine(&alias, cx);
        }
    }

    pub(super) fn request_wells_install(&mut self, alias: &str) {
        if self.wells_action_for(alias).is_some() {
            self.machines.settings.confirm_install = Some(alias.to_owned());
            self.machines.settings.confirm_remove = None;
        }
    }

    pub(super) fn cancel_wells_install(&mut self) {
        self.machines.settings.confirm_install = None;
    }

    pub(super) fn confirm_wells_install(&mut self, cx: &mut Context<Self>) {
        let Some(alias) = self.machines.settings.confirm_install.take() else {
            return;
        };
        let Some(action) = self.wells_action_for(&alias) else {
            return;
        };
        let Some(config) = self.machines.config(&alias).cloned() else {
            return;
        };
        let alias = config.alias.clone();
        let starting = MachineState::Installing {
            step: format!("{}…", action.label()),
        };
        let generation = self.machines.begin(&alias, starting);
        self.machines
            .install_steps
            .insert(alias.clone(), Vec::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (ops, paths) = (self.machines.env.ops.clone(), self.backend.paths().clone());
        cx.background_executor()
            .spawn(async move {
                let progress = |step| {
                    let _ = tx.send(InstallEvent::Step(step));
                };
                let result = ops.install(&paths, &config, action.mode(), &progress);
                let _ = tx.send(InstallEvent::Done(Box::new(result)));
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    view.apply_install_event(&alias, generation, event);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn apply_install_event(&mut self, alias: &str, generation: u64, event: InstallEvent) {
        if !self.machines.is_current(alias, generation) {
            return;
        }
        match event {
            InstallEvent::Step(step) => {
                let label = step.label();
                self.machines
                    .install_steps
                    .entry(alias.to_owned())
                    .or_default()
                    .push(label.clone());
                self.machines
                    .states
                    .insert(alias.to_owned(), MachineState::Installing { step: label });
            }
            InstallEvent::Done(result) => self.finish_install(alias, generation, *result),
        }
    }

    fn finish_install(
        &mut self,
        alias: &str,
        generation: u64,
        result: Result<CompatibilityReport, String>,
    ) {
        match result {
            Ok(report) => {
                self.refresh_machines();
                let done = MachineState::from_compat(&report).is_ready();
                self.machines.settings.notice = Some(if done {
                    (
                        false,
                        format!("Wells {BINARY_VERSION} is running on {alias}."),
                    )
                } else {
                    (
                        true,
                        format!("Wells was copied to {alias}, but it is not ready yet."),
                    )
                });
                self.apply_machine_compat(alias, generation, Ok(report));
            }
            Err(message) => {
                let failed = format!("Could not install Wells on {alias}: {message}");
                self.machines.settings.notice = Some((true, failed.clone()));
                self.machines
                    .states
                    .insert(alias.to_owned(), MachineState::Failed { message: failed });
            }
        }
    }
}

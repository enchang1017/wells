use std::collections::HashMap;

use gpui::Context;
use wells_core::{MachineConfig, SshConfigHost};

use super::WellsAppView;
use crate::machines::registry::{
    add_from_form, discover_hosts, import_ssh_host, load_registered, remove_machine, rename_machine,
};
use crate::machines::{AddMachineForm, MachineEnv, MachineState, unregistered_hosts};

#[derive(Default)]
pub(super) struct MachineSettingsUi {
    pub(super) renaming: Option<(String, String)>,
    pub(super) confirm_remove: Option<String>,
    pub(super) confirm_install: Option<String>,
    pub(super) notice: Option<(bool, String)>,
}

pub(super) struct MachineCenter {
    pub(super) env: MachineEnv,
    pub(super) registered: Vec<MachineConfig>,
    pub(super) discovered: Vec<SshConfigHost>,
    pub(super) load_error: Option<String>,
    pub(super) states: HashMap<String, MachineState>,
    pub(super) install_steps: HashMap<String, Vec<String>>,
    checks: HashMap<String, u64>,
    pub(super) settings: MachineSettingsUi,
}

fn default_env() -> MachineEnv {
    if cfg!(test) {
        MachineEnv::unavailable()
    } else {
        MachineEnv::system(Some(crate::backend::resolve_wells_cli_binary()))
    }
}

impl Default for MachineCenter {
    fn default() -> Self {
        Self::new(default_env())
    }
}

impl MachineCenter {
    pub(super) fn new(env: MachineEnv) -> Self {
        Self {
            env,
            registered: Vec::new(),
            discovered: Vec::new(),
            load_error: None,
            states: HashMap::new(),
            install_steps: HashMap::new(),
            checks: HashMap::new(),
            settings: MachineSettingsUi::default(),
        }
    }

    pub(super) fn config(&self, alias: &str) -> Option<&MachineConfig> {
        self.registered
            .iter()
            .find(|m| m.alias.eq_ignore_ascii_case(alias))
    }

    pub(super) fn unregistered(&self) -> Vec<SshConfigHost> {
        unregistered_hosts(&self.registered, &self.discovered)
    }

    pub(super) fn begin(&mut self, alias: &str, state: MachineState) -> u64 {
        let generation = self.checks.get(alias).copied().unwrap_or(0) + 1;
        self.checks.insert(alias.to_owned(), generation);
        self.states.insert(alias.to_owned(), state);
        generation
    }

    fn begin_check(&mut self, alias: &str) -> u64 {
        self.begin(alias, MachineState::Checking { ssh_ok: false })
    }

    pub(super) fn is_installing(&self, alias: &str) -> bool {
        matches!(
            self.states.get(alias),
            Some(MachineState::Installing { .. })
        )
    }

    pub(super) fn is_current(&self, alias: &str, generation: u64) -> bool {
        self.checks.get(alias) == Some(&generation)
    }
}

impl WellsAppView {
    pub(super) fn refresh_machines(&mut self) {
        let paths = self.backend.paths().clone();
        let center = &mut self.machines;
        let (registered, registry_error) = match load_registered(&paths) {
            Ok(list) => (list, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let (discovered, ssh_error) = match discover_hosts(center.env.ssh_config.as_deref()) {
            Ok(list) => (list, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        center.registered = registered;
        center.discovered = discovered;
        center.load_error = registry_error.or(ssh_error);
        let known: Vec<String> = center.registered.iter().map(|m| m.alias.clone()).collect();
        center.states.retain(|alias, _| known.contains(alias));
    }

    pub(super) fn check_machine(&mut self, alias: &str, cx: &mut Context<Self>) {
        let Some(config) = self.machines.config(alias).cloned() else {
            return;
        };
        let alias = config.alias.clone();
        if self.machines.is_installing(&alias) {
            return;
        }
        let generation = self.machines.begin_check(&alias);
        let ops = self.machines.env.ops.clone();
        let paths = self.backend.paths().clone();
        cx.spawn(async move |this, cx| {
            let (login_ops, login_paths, login_config) =
                (ops.clone(), paths.clone(), config.clone());
            let login = cx
                .background_executor()
                .spawn(async move { login_ops.login(&login_paths, &login_config) })
                .await;
            let reachable = this
                .update(cx, |view, cx| {
                    let ok = view.apply_machine_login(&config, generation, login);
                    if ok {
                        view.on_space_machine_reachable(&config.alias, cx);
                    }
                    cx.notify();
                    ok
                })
                .unwrap_or(false);
            if !reachable {
                return;
            }
            let compat = cx
                .background_executor()
                .spawn(async move { ops.compatibility(&paths, &config) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_machine_compat(&alias, generation, compat);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_machine_login(
        &mut self,
        config: &MachineConfig,
        generation: u64,
        login: Result<wells_core::LoginReport, String>,
    ) -> bool {
        let alias = config.alias.as_str();
        if !self.machines.is_current(alias, generation) {
            return false;
        }
        let state = match login {
            Ok(report) => MachineState::from_login(&report.outcome, config),
            Err(message) => Some(MachineState::Failed { message }),
        };
        let reachable = state.is_none();
        let state = state.unwrap_or(MachineState::Checking { ssh_ok: true });
        self.machines.states.insert(alias.to_owned(), state);
        reachable
    }

    pub(super) fn apply_machine_compat(
        &mut self,
        alias: &str,
        generation: u64,
        compat: Result<wells_core::CompatibilityReport, String>,
    ) {
        if !self.machines.is_current(alias, generation) {
            return;
        }
        let state = match compat {
            Ok(report) => MachineState::from_compat(&report),
            Err(message) => MachineState::Failed { message },
        };
        self.machines.states.insert(alias.to_owned(), state);
        if self.space_modal.error.is_some() && self.space_modal.machine == alias {
            self.space_modal.error = None;
        }
    }

    pub(super) fn add_machine(&mut self, form: &AddMachineForm) -> Result<String, String> {
        let added = add_from_form(self.backend.paths(), form)?;
        self.refresh_machines();
        Ok(added.alias)
    }

    pub(super) fn import_machine(&mut self, host: &SshConfigHost) -> Result<String, String> {
        let added = import_ssh_host(self.backend.paths(), host)?;
        self.refresh_machines();
        Ok(added.alias)
    }

    pub(super) fn rename_machine(
        &mut self,
        old: &str,
        new: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let renamed = rename_machine(self.backend.paths(), old, new)?;
        let (old, new) = (renamed.old_config.alias, renamed.new_config.alias);
        let mut moved = false;
        for space in &mut self.state.layout.spaces {
            if space.machine.as_deref() == Some(old.as_str()) {
                space.machine = Some(new.clone());
                moved = true;
            }
        }
        if moved {
            self.save_layout();
        }
        self.stop_machine_tunnel_later(old, cx);
        self.refresh_machines();
        Ok(new)
    }

    pub(super) fn remove_machine(
        &mut self,
        alias: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let removed = remove_machine(self.backend.paths(), alias)?;
        self.stop_machine_tunnel_later(removed.alias.clone(), cx);
        self.machines.states.remove(&removed.alias);
        self.refresh_machines();
        Ok(removed.alias)
    }

    fn stop_machine_tunnel_later(&self, alias: String, cx: &mut Context<Self>) {
        let ops = self.machines.env.ops.clone();
        let paths = self.backend.paths().clone();
        cx.background_executor()
            .spawn(async move { ops.stop_tunnel(&paths, &alias) })
            .detach();
    }
}

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use tokio::sync::watch;
use wells_core::dir_listing::{DirListing, list_local_dirs};
use wells_core::remote_install::{InstallMode, InstallStep};
use wells_core::{
    CompatibilityReport, CompatibilityStatus, LoginOutcome, LoginReport, MachineConfig,
    RuntimePaths,
};

use super::ops::{ListTarget, MachineOps};

pub struct FakeMachineOps {
    pub home: String,
    pub dirs: HashMap<String, Vec<String>>,
    pub login: Mutex<LoginOutcome>,
    pub compat: Mutex<(CompatibilityStatus, Option<String>)>,
    pub calls: Mutex<Vec<String>>,
    pub install_error: Mutex<Option<String>>,
}

impl FakeMachineOps {
    pub fn new(home: &str, dirs: &[(&str, &[&str])]) -> Self {
        Self {
            home: home.to_owned(),
            dirs: dirs
                .iter()
                .map(|(dir, names)| {
                    let mut names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
                    names.sort_by_key(|n| n.to_lowercase());
                    ((*dir).to_owned(), names)
                })
                .collect(),
            login: Mutex::new(LoginOutcome::Connected {
                tunnel_ready: false,
                daemon_pid: None,
                message: "ok".to_owned(),
            }),
            compat: Mutex::new((CompatibilityStatus::Compatible, Some("0.4.1".to_owned()))),
            calls: Mutex::new(Vec::new()),
            install_error: Mutex::new(None),
        }
    }

    pub fn fail_install(&self, message: &str) {
        *self.install_error.lock().expect("install") = Some(message.to_owned());
    }

    pub fn set_login(&self, outcome: LoginOutcome) {
        *self.login.lock().expect("login") = outcome;
    }

    pub fn set_compat(&self, status: CompatibilityStatus, cli: Option<&str>) {
        *self.compat.lock().expect("compat") = (status, cli.map(str::to_owned));
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }

    fn record(&self, call: String) {
        self.calls.lock().expect("calls").push(call);
    }
}

impl MachineOps for FakeMachineOps {
    fn list_dirs(
        &self,
        target: &ListTarget,
        path: &str,
        _cancel: watch::Receiver<bool>,
    ) -> Result<DirListing, String> {
        match target {
            ListTarget::Local => {
                self.record(format!("list local {path}"));
                list_local_dirs(Path::new(path)).map_err(|err| err.message())
            }
            ListTarget::Remote(config) => {
                self.record(format!("list {} {path}", config.alias));
                let dir = if path.is_empty() {
                    self.home.as_str()
                } else {
                    path
                };
                let entries = self
                    .dirs
                    .get(dir)
                    .cloned()
                    .ok_or_else(|| format!("Cannot open {dir}"))?;
                Ok(DirListing {
                    dir: dir.to_owned(),
                    entries,
                    truncated: false,
                })
            }
        }
    }

    fn login(&self, _: &RuntimePaths, config: &MachineConfig) -> Result<LoginReport, String> {
        self.record(format!("login {}", config.alias));
        Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: self.login.lock().expect("login").clone(),
        })
    }

    fn compatibility(
        &self,
        _: &RuntimePaths,
        config: &MachineConfig,
    ) -> Result<CompatibilityReport, String> {
        self.record(format!("compat {}", config.alias));
        let (status, cli) = self.compat.lock().expect("compat").clone();
        Ok(CompatibilityReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            status,
            local_protocol_version: "1.0.0".to_owned(),
            local_binary_version: "0.4.1".to_owned(),
            remote_protocol_version: None,
            remote_server_version: None,
            remote_binary_version: None,
            remote_cli_version: cli,
            fingerprint_hint: None,
            message: "fake".to_owned(),
            recommended_action: None,
        })
    }

    fn stop_tunnel(&self, _: &RuntimePaths, alias: &str) {
        self.record(format!("stop {alias}"));
    }

    fn install(
        &self,
        paths: &RuntimePaths,
        config: &MachineConfig,
        mode: InstallMode,
        progress: &dyn Fn(InstallStep),
    ) -> Result<CompatibilityReport, String> {
        self.record(format!("install {} {}", config.alias, mode.token()));
        progress(InstallStep::CheckingPlatform);
        if let Some(message) = self.install_error.lock().expect("install").clone() {
            return Err(message);
        }
        progress(InstallStep::Uploading { bytes: 1_048_576 });
        progress(InstallStep::CheckingCompatibility);
        self.set_compat(CompatibilityStatus::Compatible, Some("0.4.1"));
        self.compatibility(paths, config)
    }
}

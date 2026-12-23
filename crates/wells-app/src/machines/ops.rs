use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use wells_core::dir_listing::{
    DirListing, build_remote_list_spec, list_local_dirs, list_remote_dirs,
};
use wells_core::remote_install::{
    InstallMode, InstallOptions, InstallStep, inspect_local_binary, install_and_verify,
};
use wells_core::{
    CompatibilityReport, LoginOptions, LoginReport, MachineConfig, RuntimePaths,
    check_machine_compatibility, default_ssh_config_path, login_machine, stop_machine_tunnel,
};

pub const LIST_CONNECT_TIMEOUT_SECS: u64 = 8;
pub const LIST_TIMEOUT: Duration = Duration::from_secs(12);
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
pub const COMPAT_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListTarget {
    Local,
    Remote(MachineConfig),
}

pub trait MachineOps: Send + Sync {
    fn list_dirs(
        &self,
        target: &ListTarget,
        path: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<DirListing, String>;
    fn login(&self, paths: &RuntimePaths, config: &MachineConfig) -> Result<LoginReport, String>;
    fn compatibility(
        &self,
        paths: &RuntimePaths,
        config: &MachineConfig,
    ) -> Result<CompatibilityReport, String>;
    fn stop_tunnel(&self, paths: &RuntimePaths, alias: &str);
    fn install(
        &self,
        paths: &RuntimePaths,
        config: &MachineConfig,
        mode: InstallMode,
        progress: &dyn Fn(InstallStep),
    ) -> Result<CompatibilityReport, String>;
}

pub struct SystemMachineOps {
    wells_bin: Option<PathBuf>,
}

impl SystemMachineOps {
    pub fn new(wells_bin: Option<PathBuf>) -> Self {
        Self { wells_bin }
    }
}

fn block_on<T>(future: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("Cannot start a background runtime: {err}"))?
        .block_on(future)
}

fn local_dir(path: &str) -> Result<PathBuf, String> {
    if !path.is_empty() {
        return Ok(PathBuf::from(path));
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "Cannot find your home folder.".to_owned())
}

impl MachineOps for SystemMachineOps {
    fn list_dirs(
        &self,
        target: &ListTarget,
        path: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<DirListing, String> {
        match target {
            ListTarget::Local => list_local_dirs(&local_dir(path)?).map_err(|err| err.message()),
            ListTarget::Remote(config) => {
                let spec = build_remote_list_spec(config, LIST_CONNECT_TIMEOUT_SECS)
                    .map_err(|err| err.to_string())?;
                block_on(async {
                    list_remote_dirs(&spec, path, LIST_TIMEOUT, cancel)
                        .await
                        .map_err(|err| err.message())
                })
            }
        }
    }

    fn login(&self, paths: &RuntimePaths, config: &MachineConfig) -> Result<LoginReport, String> {
        let options = LoginOptions {
            interactive: false,
            establish_tunnel: false,
            timeout: LOGIN_TIMEOUT,
        };
        let (_tx, rx) = watch::channel(false);
        block_on(async {
            login_machine(None, paths, config, options, rx)
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn compatibility(
        &self,
        paths: &RuntimePaths,
        config: &MachineConfig,
    ) -> Result<CompatibilityReport, String> {
        let (_tx, rx) = watch::channel(false);
        let exe = self.wells_bin.as_deref();
        block_on(async {
            check_machine_compatibility(exe, paths, config, COMPAT_TIMEOUT, rx)
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn stop_tunnel(&self, paths: &RuntimePaths, alias: &str) {
        let _ = block_on(async {
            stop_machine_tunnel(paths, alias, Duration::from_secs(3))
                .await
                .map_err(|err| err.to_string())
        });
    }

    fn install(
        &self,
        paths: &RuntimePaths,
        config: &MachineConfig,
        mode: InstallMode,
        progress: &dyn Fn(InstallStep),
    ) -> Result<CompatibilityReport, String> {
        let source = self
            .wells_bin
            .as_deref()
            .ok_or_else(|| "Cannot find the Wells command-line tool in this app.".to_owned())?;
        let binary = inspect_local_binary(source).map_err(|err| err.message())?;
        let options = InstallOptions::new(mode);
        let (_tx, rx) = watch::channel(false);
        block_on(async {
            install_and_verify(Some(source), paths, config, &binary, &options, progress, rx)
                .await
                .map(|report| report.compatibility)
                .map_err(|err| err.message())
        })
    }
}

pub struct UnavailableOps;

const UNAVAILABLE: &str = "Machine access is turned off here.";

impl MachineOps for UnavailableOps {
    fn list_dirs(
        &self,
        _: &ListTarget,
        _: &str,
        _: watch::Receiver<bool>,
    ) -> Result<DirListing, String> {
        Err(UNAVAILABLE.to_owned())
    }

    fn login(&self, _: &RuntimePaths, _: &MachineConfig) -> Result<LoginReport, String> {
        Err(UNAVAILABLE.to_owned())
    }

    fn compatibility(
        &self,
        _: &RuntimePaths,
        _: &MachineConfig,
    ) -> Result<CompatibilityReport, String> {
        Err(UNAVAILABLE.to_owned())
    }

    fn stop_tunnel(&self, _: &RuntimePaths, _: &str) {}

    fn install(
        &self,
        _: &RuntimePaths,
        _: &MachineConfig,
        _: InstallMode,
        _: &dyn Fn(InstallStep),
    ) -> Result<CompatibilityReport, String> {
        Err(UNAVAILABLE.to_owned())
    }
}

#[derive(Clone)]
pub struct MachineEnv {
    pub ops: Arc<dyn MachineOps>,
    pub ssh_config: Option<PathBuf>,
    pub local_home: Option<String>,
}

impl MachineEnv {
    pub fn system(wells_bin: Option<PathBuf>) -> Self {
        Self {
            ops: Arc::new(SystemMachineOps::new(wells_bin)),
            ssh_config: Some(default_ssh_config_path()),
            local_home: std::env::var("HOME").ok().filter(|home| !home.is_empty()),
        }
    }

    pub fn unavailable() -> Self {
        Self {
            ops: Arc::new(UnavailableOps),
            ssh_config: None,
            local_home: None,
        }
    }

    pub fn with_ops(ops: Arc<dyn MachineOps>, ssh_config: Option<&Path>, home: &str) -> Self {
        Self {
            ops,
            ssh_config: ssh_config.map(Path::to_path_buf),
            local_home: Some(home.to_owned()),
        }
    }
}

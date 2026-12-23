use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::script::{
    INSTALL_DESTINATION, InstallHeader, InstalledPaths, ProbeReport, REMOTE_INSTALL_COMMAND,
    REMOTE_PROBE_COMMAND, parse_install_output, parse_probe_output,
};
use super::{InstallError, InstallMode, InstallStep, Transfer, classify_install_failure};
use crate::dir_listing::{RemoteRun, run_with_stdin};
use crate::files::hash_file_sha256;
use crate::handshake::BINARY_VERSION;
use crate::machine::{MachineConfig, MachineRegistry, machines_registry_path, stop_machine_tunnel};
use crate::machine_mgmt::{
    CompatibilityReport, CompatibilityStatus, SshExecSpec, SshFailureKind, build_ssh_exec_spec,
    check_machine_compatibility, parse_wells_version_output,
};
use crate::paths::RuntimePaths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBinary {
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub mode: InstallMode,
    pub connect_timeout_secs: u64,
    pub probe_timeout: Duration,
    pub upload_timeout: Duration,
    pub verify_timeout: Duration,
}

impl InstallOptions {
    pub fn new(mode: InstallMode) -> Self {
        Self {
            mode,
            connect_timeout_secs: 10,
            probe_timeout: Duration::from_secs(20),
            upload_timeout: Duration::from_secs(600),
            verify_timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub alias: String,
    pub host: String,
    pub version: String,
    pub destination: String,
    pub remote_bin: String,
    pub remote_socket: String,
    pub uploaded: bool,
    pub verified: bool,
    pub compatibility: CompatibilityReport,
    pub message: String,
}

fn ssh_error(reason: String) -> InstallError {
    InstallError::Ssh(SshFailureKind::Other {
        exit_code: None,
        message: reason,
    })
}

fn local_version(path: &Path) -> Result<String, InstallError> {
    let output = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| InstallError::LocalBinary(format!("{}: {err}", path.display())))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_wells_version_output(&stdout) {
        Some(version) if output.status.success() => Ok(version),
        _ => Err(InstallError::LocalBinary(format!(
            "{} did not report a version",
            path.display()
        ))),
    }
}

pub fn inspect_local_binary(path: &Path) -> Result<LocalBinary, InstallError> {
    if !path.is_absolute() || !path.is_file() {
        return Err(InstallError::LocalBinary(format!(
            "{} was not found",
            path.display()
        )));
    }
    let version = local_version(path)?;
    if version != BINARY_VERSION {
        return Err(InstallError::VersionMismatch {
            expected: BINARY_VERSION.to_owned(),
            found: version,
        });
    }
    let (sha256, size) =
        hash_file_sha256(path).map_err(|err| InstallError::LocalBinary(err.to_string()))?;
    Ok(LocalBinary {
        path: path.to_path_buf(),
        sha256,
        size,
        version,
    })
}

fn spec(
    config: &MachineConfig,
    options: &InstallOptions,
    command: &str,
) -> Result<SshExecSpec, InstallError> {
    build_ssh_exec_spec(config, false, options.connect_timeout_secs, &[command])
        .map_err(|err| ssh_error(err.to_string()))
}

async fn run(
    spec: &SshExecSpec,
    input: Vec<u8>,
    timeout: Duration,
    cancel: watch::Receiver<bool>,
) -> Result<RemoteRun, InstallError> {
    run_with_stdin(spec, input, timeout, cancel)
        .await
        .map_err(|err| ssh_error(format!("Cannot run ssh: {err}")))
}

fn succeeded(run: &RemoteRun) -> bool {
    !run.timed_out && !run.cancelled && run.exit_code == Some(0)
}

pub async fn probe_remote(
    config: &MachineConfig,
    options: &InstallOptions,
    cancel: watch::Receiver<bool>,
) -> Result<ProbeReport, InstallError> {
    let spec = spec(config, options, REMOTE_PROBE_COMMAND)?;
    let outcome = run(&spec, Vec::new(), options.probe_timeout, cancel).await?;
    if !succeeded(&outcome) {
        return Err(classify_install_failure(&outcome));
    }
    parse_probe_output(&outcome.stdout)
}

pub async fn run_install_step(
    config: &MachineConfig,
    header: &InstallHeader,
    binary: &Path,
    options: &InstallOptions,
    cancel: watch::Receiver<bool>,
) -> Result<InstalledPaths, InstallError> {
    let mut input = header.encode()?.into_bytes();
    if header.transfer == Transfer::Upload {
        let bytes = std::fs::read(binary)
            .map_err(|err| InstallError::LocalBinary(format!("{}: {err}", binary.display())))?;
        input.extend_from_slice(&bytes);
    }
    let spec = spec(config, options, REMOTE_INSTALL_COMMAND)?;
    let outcome = run(&spec, input, options.upload_timeout, cancel).await?;
    if !succeeded(&outcome) {
        return Err(classify_install_failure(&outcome));
    }
    parse_install_output(&outcome.stdout)
}

pub async fn install_binary(
    config: &MachineConfig,
    binary: &LocalBinary,
    options: &InstallOptions,
    progress: &dyn Fn(InstallStep),
    cancel: watch::Receiver<bool>,
) -> Result<(InstalledPaths, Transfer), InstallError> {
    progress(InstallStep::CheckingPlatform);
    let probe = probe_remote(config, options, cancel.clone()).await?;
    probe.platform.require_supported()?;
    let transfer = if probe.existing_sha256.as_deref() == Some(binary.sha256.as_str()) {
        Transfer::Keep
    } else {
        Transfer::Upload
    };
    progress(match transfer {
        Transfer::Upload => InstallStep::Uploading { bytes: binary.size },
        Transfer::Keep => InstallStep::Starting,
    });
    let header = InstallHeader {
        sha256: binary.sha256.clone(),
        size: binary.size,
        mode: options.mode,
        transfer,
    };
    let installed = run_install_step(config, &header, &binary.path, options, cancel).await?;
    Ok((installed, transfer))
}

pub fn record_install(
    local_paths: &RuntimePaths,
    alias: &str,
    installed: &InstalledPaths,
) -> Result<MachineConfig, InstallError> {
    let registry_err = |err: crate::machine::MachineError| InstallError::Registry(err.to_string());
    let path = machines_registry_path(local_paths);
    let mut registry = MachineRegistry::load(&path).map_err(registry_err)?;
    let current = registry
        .get(alias)
        .cloned()
        .ok_or_else(|| InstallError::Registry(format!("machine `{alias}` is not registered")))?;
    let updated = MachineConfig {
        remote_wells_bin: Some(installed.remote_bin.clone()),
        remote_socket: installed.remote_socket.clone(),
        ..current
    };
    registry.remove(alias).map_err(registry_err)?;
    registry.add(updated.clone()).map_err(registry_err)?;
    registry.save_atomic(&path).map_err(registry_err)?;
    Ok(updated)
}

fn summary(config: &MachineConfig, compat: &CompatibilityReport) -> (bool, String) {
    if compat.status == CompatibilityStatus::Compatible {
        return (
            true,
            format!(
                "Installed Wells {} on {} at {INSTALL_DESTINATION}; it is running and compatible.",
                compat.local_binary_version, config.alias
            ),
        );
    }
    (
        false,
        format!(
            "Installed Wells on {}, but the connection check reported {}: {}",
            config.alias,
            compat.status.label(),
            compat.message
        ),
    )
}

pub async fn install_and_verify(
    exe: Option<&Path>,
    local_paths: &RuntimePaths,
    config: &MachineConfig,
    binary: &LocalBinary,
    options: &InstallOptions,
    progress: &dyn Fn(InstallStep),
    cancel: watch::Receiver<bool>,
) -> Result<InstallReport, InstallError> {
    let (installed, transfer) =
        install_binary(config, binary, options, progress, cancel.clone()).await?;
    let updated = record_install(local_paths, &config.alias, &installed)?;
    progress(InstallStep::CheckingCompatibility);
    let _ = stop_machine_tunnel(local_paths, &updated.alias, Duration::from_secs(2)).await;
    let compat =
        check_machine_compatibility(exe, local_paths, &updated, options.verify_timeout, cancel)
            .await
            .map_err(|err| ssh_error(err.to_string()))?;
    let (verified, message) = summary(&updated, &compat);
    Ok(InstallReport {
        alias: updated.alias.clone(),
        host: updated.host.clone(),
        version: binary.version.clone(),
        destination: INSTALL_DESTINATION.to_owned(),
        remote_bin: installed.remote_bin,
        remote_socket: installed.remote_socket,
        uploaded: transfer == Transfer::Upload,
        verified,
        compatibility: compat,
        message,
    })
}

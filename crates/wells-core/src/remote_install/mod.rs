mod run;
mod script;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::dir_listing::RemoteRun;
use crate::machine_mgmt::{SshFailureKind, classify_ssh_failure};

pub use run::{
    InstallOptions, InstallReport, LocalBinary, inspect_local_binary, install_and_verify,
    install_binary, probe_remote, record_install, run_install_step,
};
pub use script::{
    INSTALL_DESTINATION, InstallHeader, InstalledPaths, ProbeReport, RELATIVE_REMOTE_BIN,
    REMOTE_INSTALL_COMMAND, REMOTE_PROBE_COMMAND, RemotePlatform, parse_install_output,
    parse_probe_output,
};

pub const EXIT_BAD_HEADER: i32 = 64;
pub const EXIT_UNSUPPORTED: i32 = 70;
pub const EXIT_CREATE_FAILED: i32 = 73;
pub const EXIT_WRITE_FAILED: i32 = 74;
pub const EXIT_SIZE_MISMATCH: i32 = 75;
pub const EXIT_CHECKSUM_MISMATCH: i32 = 76;
pub const EXIT_REPLACE_FAILED: i32 = 77;
pub const EXIT_DAEMON_FAILED: i32 = 78;

const MAX_REMOTE_BIN_LEN: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMode {
    Start,
    Restart,
}

impl InstallMode {
    pub fn token(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transfer {
    Upload,
    Keep,
}

impl Transfer {
    pub fn token(self) -> &'static str {
        match self {
            Self::Upload => "upload",
            Self::Keep => "keep",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    CheckingPlatform,
    Uploading { bytes: u64 },
    Starting,
    CheckingCompatibility,
}

impl InstallStep {
    pub fn label(self) -> String {
        match self {
            Self::CheckingPlatform => "Checking the machine…".to_owned(),
            Self::Uploading { bytes } => format!(
                "Copying Wells ({:.1} MB) and verifying its checksum…",
                bytes as f64 / 1_048_576.0
            ),
            Self::Starting => "Wells is starting there.".to_owned(),
            Self::CheckingCompatibility => "Checking the connection to Wells there…".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    LocalBinary(String),
    VersionMismatch { expected: String, found: String },
    UnsupportedPlatform { os: String, arch: String },
    DiskFull(String),
    Permission(String),
    WriteFailed(String),
    TransferIncomplete,
    ChecksumMismatch,
    DaemonStart(String),
    Ssh(SshFailureKind),
    Malformed(String),
    Registry(String),
}

impl InstallError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::LocalBinary(_) | Self::VersionMismatch { .. } => "local_binary",
            Self::UnsupportedPlatform { .. } => "unsupported_platform",
            Self::DiskFull(_) => "disk_full",
            Self::Permission(_) => "permission",
            Self::WriteFailed(_) => "write_failed",
            Self::TransferIncomplete => "transfer_incomplete",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::DaemonStart(_) => "daemon_start",
            Self::Ssh(_) => "ssh",
            Self::Malformed(_) => "malformed",
            Self::Registry(_) => "registry",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::LocalBinary(reason) => format!("Cannot use the local Wells program: {reason}"),
            Self::VersionMismatch { expected, found } => format!(
                "The local Wells program is {found}, but this build is {expected}. Reinstall Wells and try again."
            ),
            Self::UnsupportedPlatform { os, arch } => format!(
                "The machine runs {os} {arch}. Wells can only install itself on Apple Silicon Macs (Darwin arm64) for now."
            ),
            Self::DiskFull(detail) => {
                format!("The machine is out of disk space; nothing was installed. {detail}")
            }
            Self::Permission(detail) => format!(
                "Wells cannot write to ~/.local/bin on the machine; nothing was installed. {detail}"
            ),
            Self::WriteFailed(detail) => {
                format!("Copying Wells failed; nothing was installed. {detail}")
            }
            Self::TransferIncomplete => {
                "The copy was cut off before it finished; nothing was installed. Try again."
                    .to_owned()
            }
            Self::ChecksumMismatch => {
                "The copied file did not match its SHA-256 checksum; nothing was installed."
                    .to_owned()
            }
            Self::DaemonStart(detail) => {
                format!("Wells was installed but could not start there. {detail}")
            }
            Self::Ssh(kind) => format!("SSH failed: {}", kind.message()),
            Self::Malformed(reason) => format!("Unexpected reply from the machine: {reason}"),
            Self::Registry(reason) => format!("Cannot update the machine registry: {reason}"),
        }
    }
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for InstallError {}

pub fn is_safe_remote_bin(bin: &str) -> bool {
    let shaped = bin.starts_with('/') || bin == RELATIVE_REMOTE_BIN;
    shaped
        && bin.len() <= MAX_REMOTE_BIN_LEN
        && !bin.split('/').any(|part| part == "..")
        && bin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '+' | '-'))
}

fn stderr_summary(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn is_disk_full(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("no space left") || lower.contains("disk quota")
}

fn unsupported_from_stderr(stderr: &str) -> InstallError {
    let line = stderr.lines().map(str::trim).find(|l| !l.is_empty());
    let mut parts = line.unwrap_or_default().split_whitespace();
    InstallError::UnsupportedPlatform {
        os: parts.next().unwrap_or("an unknown OS").to_owned(),
        arch: parts.next().unwrap_or("").to_owned(),
    }
}

pub fn classify_install_failure(run: &RemoteRun) -> InstallError {
    let ssh = || {
        InstallError::Ssh(classify_ssh_failure(
            run.exit_code,
            run.signal,
            &run.stderr,
            run.timed_out,
            run.cancelled,
        ))
    };
    if run.timed_out || run.cancelled {
        return ssh();
    }
    let detail = stderr_summary(&run.stderr);
    if is_disk_full(&run.stderr) && run.exit_code != Some(255) {
        return InstallError::DiskFull(detail);
    }
    match run.exit_code {
        Some(EXIT_BAD_HEADER) => InstallError::Malformed("the install request was rejected".into()),
        Some(EXIT_UNSUPPORTED) => unsupported_from_stderr(&run.stderr),
        Some(EXIT_CREATE_FAILED | EXIT_REPLACE_FAILED) => InstallError::Permission(detail),
        Some(EXIT_WRITE_FAILED) => InstallError::WriteFailed(detail),
        Some(EXIT_SIZE_MISMATCH) => InstallError::TransferIncomplete,
        Some(EXIT_CHECKSUM_MISMATCH) => InstallError::ChecksumMismatch,
        Some(EXIT_DAEMON_FAILED) => InstallError::DaemonStart(detail),
        _ => ssh(),
    }
}

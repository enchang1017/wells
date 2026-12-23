//! Multi-machine SSH Unix socket forwarding, machine registry, health monitoring,
//! and federated `machine:session` routing (F14).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::watch;
use tokio::task::JoinSet;
use wells_protocol::{SessionInfo, SessionListParams};

use crate::client::{DaemonClient, probe_daemon};
use crate::error::CoreError;
use crate::paths::{
    ENV_WELLS_LOG_DIR, ENV_WELLS_SOCKET, ENV_WELLS_STATE_DIR, RuntimePaths, validate_socket_path,
};
use crate::pid::{
    PidStatus, inspect_pid_file, is_process_alive, remove_pid_file, remove_pid_file_if_matches,
};

/// Reserved alias representing the local `wells-core` daemon.
pub const LOCAL_MACHINE_ALIAS: &str = "local";

/// Default OpenSSH client executable name.
pub const DEFAULT_SSH_BIN: &str = "ssh";

/// Environment variable overriding the SSH executable used for tunneling (e.g. stub `ssh` in tests).
pub const ENV_WELLS_SSH_BIN: &str = "WELLS_SSH_BIN";

/// Optional environment variable overriding initial reconnect backoff in milliseconds.
pub const ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS: &str = "WELLS_TUNNEL_BACKOFF_INITIAL_MS";

/// Optional environment variable overriding maximum reconnect backoff in milliseconds.
pub const ENV_WELLS_TUNNEL_BACKOFF_MAX_MS: &str = "WELLS_TUNNEL_BACKOFF_MAX_MS";

/// Optional environment variable overriding tunnel health poll interval in milliseconds.
pub const ENV_WELLS_TUNNEL_HEALTH_MS: &str = "WELLS_TUNNEL_HEALTH_MS";

/// Optional environment variable overriding transparent tunnel readiness timeout in milliseconds.
pub const ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS: &str = "WELLS_TUNNEL_CONNECT_TIMEOUT_MS";

/// Default remote Unix Domain Socket path forwarded over SSH when `--remote-socket` is omitted.
pub const DEFAULT_REMOTE_SOCKET: &str = "/tmp/wells/daemon.sock";

/// Registry filename stored inside `RuntimePaths::state_dir`.
pub const MACHINES_FILE_NAME: &str = "machines.json";

/// Subdirectory inside `RuntimePaths::state_dir` storing per-machine tunnel supervisor PID files.
pub const TUNNELS_DIR_NAME: &str = "tunnels";

/// Default initial reconnect delay for SSH tunnel backoff.
pub const DEFAULT_BACKOFF_INITIAL: Duration = Duration::from_millis(250);

/// Default maximum reconnect delay cap for SSH tunnel backoff.
pub const DEFAULT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Default backoff growth multiplier.
pub const DEFAULT_BACKOFF_MULTIPLIER: u32 = 2;

/// Default periodic health-check interval for active tunnels.
pub const DEFAULT_HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Default timeout for each remote daemon `server.status` health probe.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Default timeout for transparent tunnel startup on interactive/targeted commands (`attach`, `send`, `read`).
pub const DEFAULT_TUNNEL_ENSURE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for transparent tunnel startup during federated `wells ls`.
pub const DEFAULT_LS_TUNNEL_TIMEOUT: Duration = Duration::from_secs(2);

/// Errors returned by machine registry, target parsing, SSH command building, and routing.
#[derive(Debug, Error)]
pub enum MachineError {
    #[error("invalid machine target {raw:?}: {reason}")]
    InvalidTarget { raw: String, reason: String },

    #[error("invalid machine alias {alias:?}: {reason}")]
    InvalidAlias { alias: String, reason: String },

    #[error("invalid SSH host {host:?}: {reason}")]
    InvalidHost { host: String, reason: String },

    #[error("invalid remote socket path {path:?}: {reason}")]
    InvalidRemoteSocket { path: String, reason: String },

    #[error("invalid local socket path {path:?}: {reason}")]
    InvalidLocalSocket { path: PathBuf, reason: String },

    #[error("machine alias {alias:?} already exists")]
    DuplicateAlias { alias: String },

    #[error(
        "local socket {path:?} for machine {alias:?} is already used by machine {existing_alias:?}"
    )]
    DuplicateLocalSocket {
        alias: String,
        existing_alias: String,
        path: PathBuf,
    },

    #[error("machine {alias:?} not found (register it with `wells machine add`)")]
    MachineNotFound { alias: String },

    #[error("remote machine {alias:?} tunnel unavailable at {local_socket:?}: {reason}")]
    TunnelUnavailable {
        alias: String,
        local_socket: PathBuf,
        reason: String,
    },

    #[error("invalid machine registry at {path:?}: {reason}")]
    CorruptRegistry { path: PathBuf, reason: String },

    #[error("invalid SSH config at {path:?}: {reason}")]
    InvalidSshConfig { path: PathBuf, reason: String },

    #[error("SSH host {alias:?} not found in {path:?}")]
    SshHostNotFound { alias: String, path: PathBuf },

    #[error("invalid remote upgrade command: {reason}")]
    InvalidUpgradeCommand { reason: String },

    #[error("invalid trusted transport command: {reason}")]
    InvalidTransportCommand { reason: String },

    #[error(transparent)]
    Core(#[from] CoreError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Parsed `machine:session` target (or local session target when `machine` is `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineTarget {
    /// Remote machine alias (`None` means local daemon).
    pub machine: Option<String>,
    /// Target session name, exact ID, or unique ID prefix on that machine.
    pub session: String,
}

impl MachineTarget {
    /// Parses `<session>`, `local:<session>`, or `<machine>:<session>`.
    pub fn parse(raw: &str) -> Result<Self, MachineError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(MachineError::InvalidTarget {
                raw: raw.to_owned(),
                reason: "target must not be empty".to_owned(),
            });
        }

        if let Some((machine_raw, session_raw)) = trimmed.split_once(':') {
            let machine_trimmed = machine_raw.trim();
            let session_trimmed = session_raw.trim();

            if machine_trimmed.is_empty() {
                return Err(MachineError::InvalidTarget {
                    raw: raw.to_owned(),
                    reason: "machine alias before ':' must not be empty".to_owned(),
                });
            }
            if session_trimmed.is_empty() {
                return Err(MachineError::InvalidTarget {
                    raw: raw.to_owned(),
                    reason: "session target after ':' must not be empty".to_owned(),
                });
            }

            if machine_trimmed.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) {
                return Ok(Self {
                    machine: None,
                    session: session_trimmed.to_owned(),
                });
            }

            let normalized_alias = validate_machine_alias(machine_trimmed).map_err(|err| {
                MachineError::InvalidTarget {
                    raw: raw.to_owned(),
                    reason: err.to_string(),
                }
            })?;

            Ok(Self {
                machine: Some(normalized_alias),
                session: session_trimmed.to_owned(),
            })
        } else {
            Ok(Self {
                machine: None,
                session: trimmed.to_owned(),
            })
        }
    }

    /// Resolves `raw` against a loaded [`MachineRegistry`]:
    /// - `local:<session>` targets the local daemon explicitly (rejects empty `<session>`).
    /// - `<alias>:<session>` routes to `<alias>` when `<alias>` is registered (rejects empty `<session>`).
    /// - When the prefix before `:` is not `local` and not a registered machine alias, the entire
    ///   trimmed string is preserved verbatim as a local session name (M1 compatibility).
    pub fn resolve_with_registry(
        raw: &str,
        registry: &MachineRegistry,
    ) -> Result<Self, MachineError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(MachineError::InvalidTarget {
                raw: raw.to_owned(),
                reason: "target must not be empty".to_owned(),
            });
        }

        if let Some((prefix_raw, session_raw)) = trimmed.split_once(':') {
            let prefix_trimmed = prefix_raw.trim();
            let session_trimmed = session_raw.trim();

            if prefix_trimmed.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) {
                if session_trimmed.is_empty() {
                    return Err(MachineError::InvalidTarget {
                        raw: raw.to_owned(),
                        reason: "session target after ':' must not be empty".to_owned(),
                    });
                }
                return Ok(Self {
                    machine: None,
                    session: session_trimmed.to_owned(),
                });
            }

            if let Some(config) = registry.get(prefix_trimmed) {
                if session_trimmed.is_empty() {
                    return Err(MachineError::InvalidTarget {
                        raw: raw.to_owned(),
                        reason: "session target after ':' must not be empty".to_owned(),
                    });
                }
                return Ok(Self {
                    machine: Some(config.alias.clone()),
                    session: session_trimmed.to_owned(),
                });
            }
        }

        Ok(Self {
            machine: None,
            session: trimmed.to_owned(),
        })
    }

    /// Returns the resolved machine display name (`"local"` or the remote alias).
    pub fn machine_name(&self) -> &str {
        self.machine.as_deref().unwrap_or(LOCAL_MACHINE_ALIAS)
    }

    /// Returns `true` when the target refers to a remote registered machine.
    pub fn is_remote(&self) -> bool {
        self.machine.is_some()
    }
}

/// Validates and normalizes a machine alias (lowercase ASCII `[a-z0-9][a-z0-9._-]{0,31}`).
pub fn validate_machine_alias(raw: &str) -> Result<String, MachineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MachineError::InvalidAlias {
            alias: raw.to_owned(),
            reason: "alias must not be empty".to_owned(),
        });
    }

    let normalized = trimmed.to_ascii_lowercase();
    if normalized == LOCAL_MACHINE_ALIAS {
        return Err(MachineError::InvalidAlias {
            alias: raw.to_owned(),
            reason: format!("{LOCAL_MACHINE_ALIAS:?} is reserved for the local daemon"),
        });
    }
    if normalized.len() > 32 {
        return Err(MachineError::InvalidAlias {
            alias: raw.to_owned(),
            reason: "alias must be at most 32 characters".to_owned(),
        });
    }

    let mut chars = normalized.chars();
    let Some(first) = chars.next() else {
        unreachable!("checked non-empty above");
    };
    if !first.is_ascii_alphanumeric() {
        return Err(MachineError::InvalidAlias {
            alias: raw.to_owned(),
            reason: "alias must start with an ASCII letter or digit".to_owned(),
        });
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(MachineError::InvalidAlias {
            alias: raw.to_owned(),
            reason: "alias may only contain ASCII letters, digits, '-', '_', and '.'".to_owned(),
        });
    }

    Ok(normalized)
}

/// Validates an SSH host specification (`user@host` or `host`), preventing option and
/// `ProxyCommand` (`%h`/`%r`) shell metacharacter injection.
///
/// Rules:
/// - Optional `user` must be non-empty, must not start with `-`, and only contain `[A-Za-z0-9._-]`.
/// - `host` must not start with `-`, and must be either:
///   - a hostname / IPv4 / SSH alias starting with ASCII alphanumeric and containing `[A-Za-z0-9._-]`, or
///   - a bracketed IPv6 literal (`[2001:db8::1]`, `[::1]`) containing only `[0-9a-fA-F:.]` with `:`.
pub fn validate_ssh_host(raw: &str) -> Result<String, MachineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MachineError::InvalidHost {
            host: raw.to_owned(),
            reason: "host must not be empty".to_owned(),
        });
    }
    if trimmed.starts_with('-') {
        return Err(MachineError::InvalidHost {
            host: raw.to_owned(),
            reason: "host must not start with '-'".to_owned(),
        });
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\0')
    {
        return Err(MachineError::InvalidHost {
            host: raw.to_owned(),
            reason: "host must not contain whitespace or control characters".to_owned(),
        });
    }

    let (user_opt, host_part) = match trimmed.split_once('@') {
        Some((user, host)) => {
            if user.is_empty() || host.is_empty() || host.contains('@') {
                return Err(MachineError::InvalidHost {
                    host: raw.to_owned(),
                    reason: "expected format <user@host> or <host>".to_owned(),
                });
            }
            (Some(user), host)
        }
        None => (None, trimmed),
    };

    if let Some(user) = user_opt {
        if user.starts_with('-') {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "SSH username must not start with '-'".to_owned(),
            });
        }
        if !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "SSH username may only contain ASCII letters, digits, '.', '_', and '-'"
                    .to_owned(),
            });
        }
    }

    if host_part.starts_with('-') {
        return Err(MachineError::InvalidHost {
            host: raw.to_owned(),
            reason: "SSH hostname must not start with '-'".to_owned(),
        });
    }

    if host_part.starts_with('[') || host_part.ends_with(']') {
        let Some(inner) = host_part
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        else {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "bracketed IPv6 host must be enclosed in '[' and ']'".to_owned(),
            });
        };
        if inner.is_empty()
            || !inner.contains(':')
            || !inner.chars().any(|c| c.is_ascii_hexdigit())
            || !inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
        {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "invalid bracketed IPv6 host literal".to_owned(),
            });
        }
    } else {
        let mut chars = host_part.chars();
        let Some(first) = chars.next() else {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "SSH hostname must not be empty".to_owned(),
            });
        };
        if !first.is_ascii_alphanumeric() {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "SSH hostname must start with an ASCII letter or digit".to_owned(),
            });
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
            return Err(MachineError::InvalidHost {
                host: raw.to_owned(),
                reason: "SSH hostname may only contain ASCII letters, digits, '.', '-', and '_'"
                    .to_owned(),
            });
        }
    }

    Ok(trimmed.to_owned())
}

/// Derives a default machine alias from `user@host` (e.g. `dev@gpu-01.internal` -> `gpu-01`).
pub fn derive_default_alias(host: &str) -> Result<String, MachineError> {
    let valid_host = validate_ssh_host(host)?;
    let host_part = valid_host
        .split_once('@')
        .map_or(valid_host.as_str(), |(_, h)| h);
    let label = host_part.split('.').next().unwrap_or(host_part);
    let sanitized: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(|c| !char::is_ascii_alphanumeric(&c));
    let candidate = if trimmed.len() > 32 {
        &trimmed[..32]
    } else {
        trimmed
    };
    validate_machine_alias(candidate)
}

/// Persisted configuration for a registered remote machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineConfig {
    /// Short unique alias used in `wells ls` and `wells attach <alias>:<session>`.
    pub alias: String,
    /// SSH destination (`user@host` or `host`).
    pub host: String,
    /// Optional SSH port override (`-p <port>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Unix Domain Socket path on the remote host.
    pub remote_socket: String,
    /// Forwarded Unix Domain Socket path on the local macOS host (`< 104` bytes).
    pub local_socket: PathBuf,
    /// Optional SSH binary path override (defaults to `"ssh"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_bin: Option<String>,
    /// Optional extra SSH flags appended before `-- <host>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_ssh_args: Vec<String>,
    /// Optional trusted user-configured stdio transport command (`argv` vector, never via shell).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_command: Option<Vec<String>>,
    /// Remote `wells` executable recorded by `wells machine install` (defaults to `wells` on PATH).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_wells_bin: Option<String>,
}

impl MachineConfig {
    /// Builds and validates a new [`MachineConfig`].
    pub fn new(
        host: impl AsRef<str>,
        alias_override: Option<&str>,
        port: Option<u16>,
        remote_socket: Option<&str>,
        local_socket: PathBuf,
    ) -> Result<Self, MachineError> {
        let valid_host = validate_ssh_host(host.as_ref())?;
        let alias = match alias_override {
            Some(explicit) => validate_machine_alias(explicit)?,
            None => derive_default_alias(&valid_host)?,
        };
        let remote = remote_socket
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_REMOTE_SOCKET)
            .to_owned();
        validate_remote_socket(&remote)?;
        validate_local_socket_path(&local_socket)?;

        Ok(Self {
            alias,
            host: valid_host,
            port,
            remote_socket: remote,
            local_socket,
            ssh_bin: None,
            extra_ssh_args: Vec::new(),
            transport_command: None,
            remote_wells_bin: None,
        })
    }

    /// Remote `wells` program used in SSH remote commands.
    pub fn remote_wells_program(&self) -> &str {
        self.remote_wells_bin
            .as_deref()
            .filter(|bin| crate::remote_install::is_safe_remote_bin(bin))
            .unwrap_or("wells")
    }

    /// Attaches a validated trusted stdio transport command to this machine configuration.
    pub fn with_transport_command(mut self, argv: Vec<String>) -> Result<Self, MachineError> {
        let validated = crate::transport::validate_transport_command(&argv).map_err(|err| {
            MachineError::InvalidTransportCommand {
                reason: err.to_string(),
            }
        })?;
        self.transport_command = Some(validated);
        Ok(self)
    }
}

/// Normalizes a filesystem path for collision checks (collapsing `.`/`..` and canonicalizing an
/// existing parent directory so `/tmp/...` and `/private/tmp/...` compare equal on macOS).
pub fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let mut lexical = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other.as_os_str()),
        }
    }

    if let (Some(parent), Some(file_name)) = (lexical.parent(), lexical.file_name())
        && !parent.as_os_str().is_empty()
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        return canon_parent.join(file_name);
    }
    lexical
}

/// Validates a remote Unix Domain Socket path for OpenSSH `-L` forwarding:
/// must be non-empty, absolute (`/...`), contain no `:` (prevents TCP forward injection),
/// and contain no control characters or NUL bytes.
pub fn validate_remote_socket(path: &str) -> Result<(), MachineError> {
    if path.is_empty() {
        return Err(MachineError::InvalidRemoteSocket {
            path: path.to_owned(),
            reason: "remote socket path must not be empty".to_owned(),
        });
    }
    if !path.starts_with('/') {
        return Err(MachineError::InvalidRemoteSocket {
            path: path.to_owned(),
            reason: "remote socket path must be an absolute path starting with '/'".to_owned(),
        });
    }
    if path.contains(':') {
        return Err(MachineError::InvalidRemoteSocket {
            path: path.to_owned(),
            reason: "remote socket path must not contain ':' (reserved by OpenSSH -L)".to_owned(),
        });
    }
    if path.chars().any(|c| c.is_control() || c == '\0') {
        return Err(MachineError::InvalidRemoteSocket {
            path: path.to_owned(),
            reason: "remote socket path must not contain control characters".to_owned(),
        });
    }
    Ok(())
}

/// Validates a local forwarded Unix Domain Socket path:
/// must be valid UTF-8, absolute, contain no `:` or control characters, and fit within
/// macOS's 104-byte `sun_path` limit.
pub fn validate_local_socket_path(path: &Path) -> Result<(), MachineError> {
    let Some(as_str) = path.to_str() else {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "local socket path must be valid UTF-8".to_owned(),
        });
    };
    if as_str.is_empty() {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "local socket path must not be empty".to_owned(),
        });
    }
    if !path.is_absolute() {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "local socket path must be an absolute path".to_owned(),
        });
    }
    if as_str.contains(':') {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "local socket path must not contain ':' (reserved by OpenSSH -L)".to_owned(),
        });
    }
    if as_str.chars().any(|c| c.is_control() || c == '\0') {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "local socket path must not contain control characters".to_owned(),
        });
    }
    validate_socket_path(path)?;
    Ok(())
}

/// Validates that `local_socket` is a valid forwarded socket path and does NOT collide with
/// the local `wells` daemon socket or PID file.
pub fn validate_local_socket_not_reserved(
    local_socket: &Path,
    local_paths: &RuntimePaths,
) -> Result<(), MachineError> {
    validate_local_socket_path(local_socket)?;
    let candidate = normalize_path_for_compare(local_socket);
    if candidate == normalize_path_for_compare(&local_paths.socket_path) {
        return Err(MachineError::InvalidLocalSocket {
            path: local_socket.to_path_buf(),
            reason: "local socket must not point to the local daemon socket".to_owned(),
        });
    }
    if candidate == normalize_path_for_compare(&local_paths.pid_path) {
        return Err(MachineError::InvalidLocalSocket {
            path: local_socket.to_path_buf(),
            reason: "local socket must not point to the local daemon PID file".to_owned(),
        });
    }
    Ok(())
}

/// Safely removes a stale Unix Domain Socket file at `path`.
///
/// Refuses to remove the local daemon socket or any non-socket file (regular file, symlink,
/// directory, etc.) inspected via `symlink_metadata`.
pub fn safe_remove_stale_socket(
    path: &Path,
    local_daemon_socket: Option<&Path>,
) -> Result<(), MachineError> {
    if let Some(daemon_sock) = local_daemon_socket
        && normalize_path_for_compare(path) == normalize_path_for_compare(daemon_sock)
    {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "refusing to remove the local daemon socket".to_owned(),
        });
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(MachineError::InvalidLocalSocket {
                    path: path.to_path_buf(),
                    reason: "path exists and is not a Unix domain socket".to_owned(),
                });
            }
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(MachineError::Io(err)),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(MachineError::Io(err)),
    }
}

/// Checks that `path` is safe to use as a tunnel socket without deleting anything yet:
/// refuses if it equals `local_daemon_socket` or exists on disk as a non-socket file.
fn check_local_socket_safe_for_tunnel(
    path: &Path,
    local_daemon_socket: Option<&Path>,
) -> Result<(), MachineError> {
    validate_local_socket_path(path)?;
    if let Some(daemon_sock) = local_daemon_socket
        && normalize_path_for_compare(path) == normalize_path_for_compare(daemon_sock)
    {
        return Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "refusing to bind tunnel over the local daemon socket".to_owned(),
        });
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_socket() => Err(MachineError::InvalidLocalSocket {
            path: path.to_path_buf(),
            reason: "path exists and is not a Unix domain socket".to_owned(),
        }),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(MachineError::Io(err)),
    }
}

/// Computes the default local forwarded socket path for `alias` next to the local daemon socket
/// and validates it against macOS's 104-byte `sun_path` limit.
pub fn default_local_socket_for_alias(
    paths: &RuntimePaths,
    alias: &str,
) -> Result<PathBuf, MachineError> {
    let valid_alias = validate_machine_alias(alias)?;
    let parent = paths
        .socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("/tmp"));
    let candidate = parent.join(format!("m-{valid_alias}.sock"));
    validate_socket_path(&candidate)?;
    Ok(candidate)
}

/// Returns the registry JSON path inside `paths.state_dir` (`machines.json`).
pub fn machines_registry_path(paths: &RuntimePaths) -> PathBuf {
    paths.state_dir.join(MACHINES_FILE_NAME)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RegistryFile {
    #[serde(default)]
    machines: Vec<MachineConfig>,
}

/// On-disk registry of remote machines persisted atomically as JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineRegistry {
    machines: BTreeMap<String, MachineConfig>,
}

impl MachineRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads the machine registry from `path`. Missing files yield an empty registry.
    pub fn load(path: &Path) -> Result<Self, MachineError> {
        let raw = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => return Err(MachineError::Io(err)),
        };

        if raw.trim().is_empty() {
            return Ok(Self::new());
        }

        let parsed: RegistryFile =
            serde_json::from_str(&raw).map_err(|err| MachineError::CorruptRegistry {
                path: path.to_path_buf(),
                reason: err.to_string(),
            })?;

        let mut registry = Self::new();
        for machine in parsed.machines {
            let normalized = validate_machine_alias(&machine.alias)?;
            validate_ssh_host(&machine.host)?;
            validate_remote_socket(&machine.remote_socket)?;
            validate_local_socket_path(&machine.local_socket)?;
            let mut normalized_cfg = machine;
            normalized_cfg.alias = normalized.clone();
            registry.add(normalized_cfg)?;
        }
        Ok(registry)
    }

    /// Atomically persists the registry to `path` via a sibling `0600` temp file, `sync_all`, and `rename`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), MachineError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let file = RegistryFile {
            machines: self.machines.values().cloned().collect(),
        };
        let mut rendered =
            serde_json::to_string_pretty(&file).map_err(|err| MachineError::CorruptRegistry {
                path: path.to_path_buf(),
                reason: err.to_string(),
            })?;
        rendered.push('\n');

        let pid = std::process::id();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(MACHINES_FILE_NAME);
        let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.tmp"));

        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        tmp_file.write_all(rendered.as_bytes())?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Inserts a new machine, rejecting duplicate aliases and duplicate `local_socket` paths.
    pub fn add(&mut self, config: MachineConfig) -> Result<(), MachineError> {
        let alias = validate_machine_alias(&config.alias)?;
        validate_ssh_host(&config.host)?;
        validate_remote_socket(&config.remote_socket)?;
        validate_local_socket_path(&config.local_socket)?;
        if let Some(ref cmd) = config.transport_command {
            crate::transport::validate_transport_command(cmd).map_err(|err| {
                MachineError::InvalidTransportCommand {
                    reason: err.to_string(),
                }
            })?;
        }
        if self.machines.contains_key(&alias) {
            return Err(MachineError::DuplicateAlias { alias });
        }
        let candidate_socket = normalize_path_for_compare(&config.local_socket);
        if let Some((existing_alias, _)) = self.machines.iter().find(|(_, existing)| {
            normalize_path_for_compare(&existing.local_socket) == candidate_socket
        }) {
            return Err(MachineError::DuplicateLocalSocket {
                alias,
                existing_alias: existing_alias.clone(),
                path: config.local_socket,
            });
        }
        let mut normalized = config;
        normalized.alias = alias.clone();
        self.machines.insert(alias, normalized);
        Ok(())
    }

    /// Inserts a new machine after additionally checking that `config.local_socket` does not
    /// collide with the local `wells` daemon socket or PID file.
    pub fn add_for_runtime(
        &mut self,
        config: MachineConfig,
        local_paths: &RuntimePaths,
    ) -> Result<(), MachineError> {
        validate_local_socket_not_reserved(&config.local_socket, local_paths)?;
        self.add(config)
    }

    /// Removes and returns a machine by alias.
    pub fn remove(&mut self, alias: &str) -> Result<MachineConfig, MachineError> {
        let key = alias.trim().to_ascii_lowercase();
        self.machines
            .remove(&key)
            .ok_or_else(|| MachineError::MachineNotFound {
                alias: alias.to_owned(),
            })
    }

    /// Renames a registered machine atomically in memory, preserving all SSH settings.
    ///
    /// When `local_paths` is provided and the machine was using its default forwarded socket
    /// (`<socket_dir>/m-<old>.sock`), the local socket path is updated to
    /// `<socket_dir>/m-<new>.sock` (subject to macOS's 104-byte limit and collision checks).
    /// Custom `--local-socket` overrides are preserved verbatim.
    pub fn rename(
        &mut self,
        old_alias: &str,
        new_alias: &str,
        local_paths: Option<&RuntimePaths>,
    ) -> Result<MachineRenameResult, MachineError> {
        let new_key = validate_machine_alias(new_alias)?;
        let old_key = old_alias.trim().to_ascii_lowercase();
        let Some(existing) = self.machines.get(&old_key) else {
            return Err(MachineError::MachineNotFound {
                alias: old_alias.to_owned(),
            });
        };
        if new_key == old_key {
            return Err(MachineError::InvalidAlias {
                alias: new_alias.to_owned(),
                reason: "new alias must differ from current alias".to_owned(),
            });
        }
        if self.machines.contains_key(&new_key) {
            return Err(MachineError::DuplicateAlias { alias: new_key });
        }

        let old_config = existing.clone();
        let mut new_config = old_config.clone();
        new_config.alias = new_key.clone();
        let mut local_socket_changed = false;

        if let Some(paths) = local_paths
            && let Ok(old_default) = default_local_socket_for_alias(paths, &old_key)
            && normalize_path_for_compare(&old_config.local_socket)
                == normalize_path_for_compare(&old_default)
        {
            let new_default = default_local_socket_for_alias(paths, &new_key)?;
            validate_local_socket_not_reserved(&new_default, paths)?;
            let candidate = normalize_path_for_compare(&new_default);
            if let Some((existing_alias, _)) = self.machines.iter().find(|(k, m)| {
                k.as_str() != old_key.as_str()
                    && normalize_path_for_compare(&m.local_socket) == candidate
            }) {
                return Err(MachineError::DuplicateLocalSocket {
                    alias: new_key,
                    existing_alias: existing_alias.clone(),
                    path: new_default,
                });
            }
            new_config.local_socket = new_default;
            local_socket_changed = true;
        }

        self.machines.remove(&old_key);
        self.machines.insert(new_key, new_config.clone());
        Ok(MachineRenameResult {
            old_config,
            new_config,
            local_socket_changed,
        })
    }

    /// Looks up a machine by alias (case-insensitive).
    pub fn get(&self, alias: &str) -> Option<&MachineConfig> {
        self.machines.get(&alias.trim().to_ascii_lowercase())
    }

    /// Returns all registered machines in deterministic alphabetical alias order.
    pub fn list(&self) -> Vec<MachineConfig> {
        self.machines.values().cloned().collect()
    }

    /// Returns `true` when no remote machines are registered.
    pub fn is_empty(&self) -> bool {
        self.machines.is_empty()
    }
}

/// Outcome of renaming a registered remote machine via [`MachineRegistry::rename`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineRenameResult {
    pub old_config: MachineConfig,
    pub new_config: MachineConfig,
    pub local_socket_changed: bool,
}

/// Resolves the SSH executable path honoring `WELLS_SSH_BIN`, `config.ssh_bin`, and `"ssh"`.
pub fn resolve_ssh_bin(config: &MachineConfig) -> String {
    let env_ssh_bin = std::env::var(ENV_WELLS_SSH_BIN)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    env_ssh_bin
        .or_else(|| {
            config
                .ssh_bin
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| DEFAULT_SSH_BIN.to_owned())
}

/// Pure, testable OpenSSH Unix socket forwarding command specification (`ssh -N -L`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshForwardSpec {
    pub program: String,
    pub args: Vec<String>,
    pub local_socket: PathBuf,
    pub remote_socket: String,
    pub host: String,
}

impl SshForwardSpec {
    /// Builds an `ssh -N -L <local.sock>:<remote.sock> <user@host>` specification from `config`.
    pub fn from_machine(config: &MachineConfig) -> Result<Self, MachineError> {
        let host = validate_ssh_host(&config.host)?;
        validate_remote_socket(&config.remote_socket)?;
        validate_local_socket_path(&config.local_socket)?;

        let local_str =
            config
                .local_socket
                .to_str()
                .ok_or_else(|| MachineError::InvalidLocalSocket {
                    path: config.local_socket.clone(),
                    reason: "local socket path must be valid UTF-8 for ssh -L".to_owned(),
                })?;

        let program = resolve_ssh_bin(config);

        let mut args = vec![
            "-N".to_owned(),
            "-o".to_owned(),
            "ExitOnForwardFailure=yes".to_owned(),
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            "ServerAliveInterval=15".to_owned(),
            "-o".to_owned(),
            "ServerAliveCountMax=3".to_owned(),
            "-o".to_owned(),
            "StreamLocalBindUnlink=yes".to_owned(),
        ];

        if let Some(port) = config.port {
            args.push("-p".to_owned());
            args.push(port.to_string());
        }

        args.push("-L".to_owned());
        args.push(format!("{local_str}:{}", config.remote_socket));

        for extra in &config.extra_ssh_args {
            args.push(extra.clone());
        }

        args.push("--".to_owned());
        args.push(host.clone());

        Ok(Self {
            program,
            args,
            local_socket: config.local_socket.clone(),
            remote_socket: config.remote_socket.clone(),
            host,
        })
    }

    /// Converts this specification into a detached-stdio `tokio::process::Command`.
    ///
    /// Keeps `stderr` inherited so tunnel diagnostics flow into the supervisor log file (when
    /// daemonized) or terminal stderr (when run interactively) without polluting JSON stdout.
    pub fn to_tokio_command(&self) -> TokioCommand {
        let mut cmd = TokioCommand::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        cmd
    }
}

/// Deterministic exponential reconnect backoff with cap and healthy-reset support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectBackoff {
    initial: Duration,
    max: Duration,
    multiplier: u32,
    attempt: u32,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new(
            DEFAULT_BACKOFF_INITIAL,
            DEFAULT_BACKOFF_MAX,
            DEFAULT_BACKOFF_MULTIPLIER,
        )
    }
}

impl ReconnectBackoff {
    /// Creates a bounded exponential backoff schedule.
    pub fn new(initial: Duration, max: Duration, multiplier: u32) -> Self {
        let safe_initial = if initial.is_zero() {
            Duration::from_millis(1)
        } else {
            initial
        };
        let safe_max = max.max(safe_initial);
        let safe_mult = multiplier.max(1);
        Self {
            initial: safe_initial,
            max: safe_max,
            multiplier: safe_mult,
            attempt: 0,
        }
    }

    /// Returns the delay for the current failure attempt and advances the attempt counter.
    pub fn next_delay(&mut self) -> Duration {
        let initial_ms = u128::from(self.initial.as_millis().max(1) as u64);
        let max_ms = u128::from(self.max.as_millis().max(1) as u64);
        let mut delay_ms = initial_ms;
        for _ in 0..self.attempt {
            delay_ms = delay_ms.saturating_mul(u128::from(self.multiplier));
            if delay_ms >= max_ms {
                delay_ms = max_ms;
                break;
            }
        }
        self.attempt = self.attempt.saturating_add(1);
        Duration::from_millis(delay_ms.min(max_ms) as u64)
    }

    /// Resets the backoff back to its initial delay after a healthy connection is established.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    /// Returns the number of consecutive reconnect attempts recorded since the last reset.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

/// Live connectivity state for a registered remote machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MachineHealth {
    Online,
    Connecting,
    Offline { reason: String },
}

impl MachineHealth {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Connecting => "connecting",
            Self::Offline { .. } => "offline",
        }
    }
}

/// Combined config and live probe status returned by `wells machine ls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineStatus {
    pub alias: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub remote_socket: String,
    pub local_socket: PathBuf,
    pub health: MachineHealth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_count: Option<usize>,
}

/// Probes a machine's local forwarded socket via `server.status` without invoking SSH.
pub async fn probe_machine_status(config: &MachineConfig) -> MachineStatus {
    let mut base = MachineStatus {
        alias: config.alias.clone(),
        host: config.host.clone(),
        port: config.port,
        remote_socket: config.remote_socket.clone(),
        local_socket: config.local_socket.clone(),
        health: MachineHealth::Offline {
            reason: "unreachable".to_owned(),
        },
        daemon_pid: None,
        session_count: None,
    };

    if !config.local_socket.exists() {
        base.health = MachineHealth::Offline {
            reason: "local forwarded socket missing".to_owned(),
        };
        return base;
    }

    match probe_daemon(&config.local_socket, DEFAULT_PROBE_TIMEOUT).await {
        Ok(Some(status)) => {
            base.health = MachineHealth::Online;
            base.daemon_pid = Some(status.pid);
            base.session_count = Some(status.session_count);
        }
        Ok(None) => {
            base.health = MachineHealth::Offline {
                reason: "daemon did not answer server.status".to_owned(),
            };
        }
        Err(err) => {
            base.health = MachineHealth::Offline {
                reason: err.to_string(),
            };
        }
    }
    base
}

/// Returns the PID file path for a machine's background tunnel supervisor
/// (`<state_dir>/tunnels/<alias>.pid`).
pub fn tunnel_pid_path(local_paths: &RuntimePaths, alias: &str) -> PathBuf {
    local_paths
        .state_dir
        .join(TUNNELS_DIR_NAME)
        .join(format!("{alias}.pid"))
}

/// Returns the log file path for a machine's background tunnel supervisor
/// (`<log_dir>/tunnel-<alias>.log`).
pub fn tunnel_log_path(local_paths: &RuntimePaths, alias: &str) -> PathBuf {
    local_paths.log_dir.join(format!("tunnel-{alias}.log"))
}

/// Builds a [`ReconnectBackoff`] honoring optional `WELLS_TUNNEL_BACKOFF_*` environment overrides.
pub fn tunnel_backoff_from_env() -> ReconnectBackoff {
    let initial =
        env_duration_ms(ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS).unwrap_or(DEFAULT_BACKOFF_INITIAL);
    let max = env_duration_ms(ENV_WELLS_TUNNEL_BACKOFF_MAX_MS).unwrap_or(DEFAULT_BACKOFF_MAX);
    ReconnectBackoff::new(initial, max, DEFAULT_BACKOFF_MULTIPLIER)
}

/// Returns the tunnel health poll interval honoring optional `WELLS_TUNNEL_HEALTH_MS`.
pub fn tunnel_health_interval_from_env() -> Duration {
    env_duration_ms(ENV_WELLS_TUNNEL_HEALTH_MS).unwrap_or(DEFAULT_HEALTH_POLL_INTERVAL)
}

/// Returns the transparent tunnel ensure timeout honoring optional `WELLS_TUNNEL_CONNECT_TIMEOUT_MS`.
pub fn tunnel_connect_timeout_from_env(default: Duration) -> Duration {
    env_duration_ms(ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS).unwrap_or(default)
}

fn env_duration_ms(key: &str) -> Option<Duration> {
    std::env::var(key)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
}

/// Background tunnel & health supervisor with automatic reconnect backoff.
///
/// Supports both:
/// - **SSH Tunnel Mode** (`spawn_ssh_tunnel` / `spawn_ssh_tunnel_guarded`): spawns `ssh -N -L`,
///   monitors child exit + `probe_daemon` health, safely unlinks stale local sockets (never
///   non-socket files or the local daemon socket), and retries with [`ReconnectBackoff`].
/// - **Health-Monitor-Only Mode** (`spawn_health_monitor`): watches an existing forwarded socket
///   (used in multi-daemon federation tests and external tunnel setups) with automatic backoff
///   tracking and reactive [`watch::Receiver<MachineHealth>`] notifications.
pub struct MachineTunnelHandle {
    health_rx: watch::Receiver<MachineHealth>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl MachineTunnelHandle {
    /// Spawns a full SSH forwarding tunnel supervisor (`ssh -N -L`) with automatic reconnect.
    pub fn spawn_ssh_tunnel(
        config: MachineConfig,
        backoff: ReconnectBackoff,
        health_poll_interval: Duration,
    ) -> Result<Self, MachineError> {
        Self::spawn_ssh_tunnel_guarded(config, None, backoff, health_poll_interval)
    }

    /// Spawns a guarded SSH forwarding tunnel supervisor (`ssh -N -L`) that refuses to overwrite
    /// or remove `local_daemon_socket` or any non-socket file at `config.local_socket`.
    pub fn spawn_ssh_tunnel_guarded(
        config: MachineConfig,
        local_daemon_socket: Option<PathBuf>,
        backoff: ReconnectBackoff,
        health_poll_interval: Duration,
    ) -> Result<Self, MachineError> {
        let spec = SshForwardSpec::from_machine(&config)?;
        check_local_socket_safe_for_tunnel(&spec.local_socket, local_daemon_socket.as_deref())?;

        let (health_tx, health_rx) = watch::channel(MachineHealth::Connecting);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run_ssh_tunnel_loop(
            spec,
            local_daemon_socket,
            backoff,
            health_poll_interval,
            health_tx,
            shutdown_rx,
        ));

        Ok(Self {
            health_rx,
            shutdown_tx,
            task,
        })
    }

    /// Spawns a health-monitoring supervisor over `local_socket` (without spawning `ssh`).
    ///
    /// Tracks `Online` / `Offline` transitions and updates a [`ReconnectBackoff`] counter so
    /// callers can reactively observe daemon disconnects and reconnects without polling loops.
    pub fn spawn_health_monitor(
        local_socket: PathBuf,
        backoff: ReconnectBackoff,
        health_poll_interval: Duration,
    ) -> Self {
        let (health_tx, health_rx) = watch::channel(MachineHealth::Connecting);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run_health_monitor_loop(
            local_socket,
            backoff,
            health_poll_interval,
            health_tx,
            shutdown_rx,
        ));

        Self {
            health_rx,
            shutdown_tx,
            task,
        }
    }

    /// Returns the latest observed [`MachineHealth`].
    pub fn current_health(&self) -> MachineHealth {
        self.health_rx.borrow().clone()
    }

    /// Subscribes to reactive health state transitions.
    pub fn subscribe_health(&self) -> watch::Receiver<MachineHealth> {
        self.health_rx.clone()
    }

    /// Signals graceful shutdown and awaits task teardown (terminating any managed `ssh` child).
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

async fn run_ssh_tunnel_loop(
    spec: SshForwardSpec,
    local_daemon_socket: Option<PathBuf>,
    mut backoff: ReconnectBackoff,
    health_poll_interval: Duration,
    health_tx: watch::Sender<MachineHealth>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let poll_interval = health_poll_interval.max(Duration::from_millis(25));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        // If another live daemon/tunnel already responds on `local_socket`, monitor it without
        // unlinking an active socket.
        if matches!(
            probe_daemon(&spec.local_socket, Duration::from_millis(250)).await,
            Ok(Some(_))
        ) {
            backoff.reset();
            let _ = health_tx.send_if_modified(|current| {
                if *current != MachineHealth::Online {
                    *current = MachineHealth::Online;
                    true
                } else {
                    false
                }
            });
            tokio::select! {
                _ = tokio::time::sleep(poll_interval) => continue,
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                    continue;
                }
            }
        }

        let _ = health_tx.send(MachineHealth::Connecting);

        // Safely clean up any stale local Unix socket before starting ssh -N -L.
        if let Some(parent) = spec.local_socket.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(err) =
            safe_remove_stale_socket(&spec.local_socket, local_daemon_socket.as_deref())
        {
            let _ = health_tx.send(MachineHealth::Offline {
                reason: err.to_string(),
            });
            return;
        }

        let mut child: Child = match spec.to_tokio_command().spawn() {
            Ok(child) => child,
            Err(err) => {
                let _ = health_tx.send(MachineHealth::Offline {
                    reason: format!("failed to spawn {}: {err}", spec.program),
                });
                let delay = backoff.next_delay();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => continue,
                    _ = shutdown_rx.changed() => break,
                }
            }
        };

        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let exit_reason = loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        let _ = safe_remove_stale_socket(
                            &spec.local_socket,
                            local_daemon_socket.as_deref(),
                        );
                        return;
                    }
                }
                status = child.wait() => {
                    break match status {
                        Ok(st) => format!("ssh tunnel exited ({st})"),
                        Err(err) => format!("ssh tunnel wait error: {err}"),
                    };
                }
                _ = ticker.tick() => {
                    if matches!(probe_daemon(&spec.local_socket, DEFAULT_PROBE_TIMEOUT).await, Ok(Some(_))) {
                        backoff.reset();
                        let _ = health_tx.send_if_modified(|current| {
                            if *current != MachineHealth::Online {
                                *current = MachineHealth::Online;
                                true
                            } else {
                                false
                            }
                        });
                    } else {
                        let _ = health_tx.send_if_modified(|current| {
                            if matches!(current, MachineHealth::Online) {
                                *current = MachineHealth::Offline {
                                    reason: "remote daemon stopped responding".to_owned(),
                                };
                                true
                            } else {
                                false
                            }
                        });
                    }
                }
            }
        };

        let _ = safe_remove_stale_socket(&spec.local_socket, local_daemon_socket.as_deref());
        let _ = health_tx.send(MachineHealth::Offline {
            reason: exit_reason,
        });

        let delay = backoff.next_delay();
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
}

/// Ensures a transparent SSH forwarding tunnel is live for `config`, launching a detached
/// background `wells machine connect <alias> --daemonized` supervisor when needed.
///
/// - Fast path: returns `Ok(())` immediately if `config.local_socket` already answers `server.status`.
/// - Safety: refuses if `config.local_socket` collides with `local_paths.socket_path`/`pid_path`
///   or exists on disk as a non-socket file (never removes non-sockets or the local daemon socket).
/// - Uses macOS re-exec + `process_group(0)` (never `fork()` in Tokio).
pub async fn ensure_machine_tunnel(
    exe_path: &Path,
    local_paths: &RuntimePaths,
    config: &MachineConfig,
    timeout: Duration,
) -> Result<(), MachineError> {
    validate_local_socket_not_reserved(&config.local_socket, local_paths)?;
    check_local_socket_safe_for_tunnel(&config.local_socket, Some(&local_paths.socket_path))?;

    if matches!(
        probe_daemon(&config.local_socket, Duration::from_millis(300)).await,
        Ok(Some(_))
    ) {
        return Ok(());
    }

    local_paths.ensure_dirs()?;
    let pid_path = tunnel_pid_path(local_paths, &config.alias);
    if let Some(parent) = pid_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut spawned_child = match inspect_pid_file(&pid_path) {
        Ok(PidStatus::Alive(_)) => None,
        _ => {
            let log_path = tunnel_log_path(local_paths, &config.alias);
            let stdout_log = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)?;
            let stderr_log = stdout_log.try_clone()?;

            let mut cmd = StdCommand::new(exe_path);
            cmd.arg("--socket")
                .arg(&local_paths.socket_path)
                .args(["machine", "connect", &config.alias, "--daemonized"])
                .env(ENV_WELLS_SOCKET, &local_paths.socket_path)
                .env(ENV_WELLS_STATE_DIR, &local_paths.state_dir)
                .env(ENV_WELLS_LOG_DIR, &local_paths.log_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout_log))
                .stderr(Stdio::from(stderr_log))
                .process_group(0);

            Some(cmd.spawn()?)
        }
    };

    let deadline = Instant::now() + timeout;
    loop {
        if matches!(
            probe_daemon(&config.local_socket, Duration::from_millis(250)).await,
            Ok(Some(_))
        ) {
            drop(spawned_child);
            return Ok(());
        }

        if let Some(ref mut child) = spawned_child
            && let Some(status) = child.try_wait()?
        {
            if matches!(
                probe_daemon(&config.local_socket, Duration::from_millis(250)).await,
                Ok(Some(_))
            ) {
                return Ok(());
            }
            return Err(MachineError::TunnelUnavailable {
                alias: config.alias.clone(),
                local_socket: config.local_socket.clone(),
                reason: format!("tunnel supervisor exited early ({status})"),
            });
        }

        if Instant::now() >= deadline {
            drop(spawned_child);
            return Err(MachineError::TunnelUnavailable {
                alias: config.alias.clone(),
                local_socket: config.local_socket.clone(),
                reason: format!(
                    "timed out after {}ms waiting for SSH tunnel to become ready",
                    timeout.as_millis()
                ),
            });
        }

        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Gracefully stops any detached background tunnel supervisor recorded for `alias`.
///
/// Returns `Ok(true)` if a live supervisor was stopped, or `Ok(false)` if none was running.
pub async fn stop_machine_tunnel(
    local_paths: &RuntimePaths,
    alias: &str,
    timeout: Duration,
) -> Result<bool, MachineError> {
    let key = alias.trim().to_ascii_lowercase();
    let pid_path = tunnel_pid_path(local_paths, &key);
    let pid = match inspect_pid_file(&pid_path) {
        Ok(PidStatus::Alive(pid)) => pid,
        Ok(PidStatus::Missing) => return Ok(false),
        Ok(PidStatus::Dead(_) | PidStatus::Corrupt) | Err(_) => {
            let _ = remove_pid_file(&pid_path);
            return Ok(false);
        }
    };

    // SAFETY: Detached tunnel supervisors are spawned with `process_group(0)`, so signaling
    // `-pid` terminates both the supervisor and its child `ssh` process cleanly.
    let _ = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGTERM) };

    let deadline = Instant::now() + timeout;
    while is_process_alive(pid) {
        if Instant::now() >= deadline {
            let _ = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
            let kill_deadline = Instant::now() + Duration::from_millis(500);
            while is_process_alive(pid) && Instant::now() < kill_deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let _ = remove_pid_file_if_matches(&pid_path, pid);
    Ok(true)
}

async fn run_health_monitor_loop(
    local_socket: PathBuf,
    mut backoff: ReconnectBackoff,
    health_poll_interval: Duration,
    health_tx: watch::Sender<MachineHealth>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let poll_interval = health_poll_interval.max(Duration::from_millis(20));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let delay = if matches!(
            probe_daemon(&local_socket, DEFAULT_PROBE_TIMEOUT).await,
            Ok(Some(_))
        ) {
            backoff.reset();
            let _ = health_tx.send_if_modified(|current| {
                if *current != MachineHealth::Online {
                    *current = MachineHealth::Online;
                    true
                } else {
                    false
                }
            });
            poll_interval
        } else {
            let reason = if local_socket.exists() {
                "remote daemon unreachable".to_owned()
            } else {
                "local forwarded socket missing".to_owned()
            };
            let _ = health_tx.send_if_modified(|current| {
                let next = MachineHealth::Offline {
                    reason: reason.clone(),
                };
                if *current != next {
                    *current = next;
                    true
                } else {
                    false
                }
            });
            backoff.next_delay()
        };

        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
}

/// Resolved routing destination for a CLI command (`wells attach`, `read`, `send`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMachineTarget {
    /// Machine alias (`"local"` or registered remote alias).
    pub machine: String,
    /// `true` when routed to a registered remote machine (should NOT auto-start local daemon).
    pub is_remote: bool,
    /// Runtime paths pointing at the target machine's Unix Domain Socket.
    pub paths: RuntimePaths,
    /// Session target string stripped of any recognized `machine:` prefix.
    pub session: String,
    /// Registered [`MachineConfig`] when `is_remote` is `true` (used for transparent forwarding).
    pub machine_config: Option<MachineConfig>,
}

/// Resolves `raw_target` (`<session>`, `local:<session>`, or `<machine>:<session>`) into
/// the destination [`RuntimePaths`] and session target.
///
/// When `raw_target` contains `:` but the prefix before `:` is neither `local` nor a registered
/// machine alias, the entire trimmed string is treated as a local session name (M1).
pub fn resolve_socket_for_target(
    local_paths: &RuntimePaths,
    raw_target: &str,
) -> Result<ResolvedMachineTarget, MachineError> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(MachineError::InvalidTarget {
            raw: raw_target.to_owned(),
            reason: "target must not be empty".to_owned(),
        });
    }

    if !trimmed.contains(':') {
        return Ok(ResolvedMachineTarget {
            machine: LOCAL_MACHINE_ALIAS.to_owned(),
            is_remote: false,
            paths: local_paths.clone(),
            session: trimmed.to_owned(),
            machine_config: None,
        });
    }

    let registry = MachineRegistry::load(&machines_registry_path(local_paths))?;
    let parsed = MachineTarget::resolve_with_registry(trimmed, &registry)?;
    match parsed.machine {
        None => Ok(ResolvedMachineTarget {
            machine: LOCAL_MACHINE_ALIAS.to_owned(),
            is_remote: false,
            paths: local_paths.clone(),
            session: parsed.session,
            machine_config: None,
        }),
        Some(alias) => {
            let config = registry
                .get(&alias)
                .ok_or_else(|| MachineError::MachineNotFound {
                    alias: alias.clone(),
                })?;
            validate_local_socket_not_reserved(&config.local_socket, local_paths)?;
            let mut remote_paths = local_paths.clone();
            remote_paths.socket_path = config.local_socket.clone();
            remote_paths.pid_path = crate::paths::pid_path_for_socket(&config.local_socket);
            Ok(ResolvedMachineTarget {
                machine: alias,
                is_remote: true,
                paths: remote_paths,
                session: parsed.session,
                machine_config: Some(config.clone()),
            })
        }
    }
}

/// Session entry annotated with its owning machine alias (`"local"` or remote alias).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedSession {
    pub machine: String,
    #[serde(flatten)]
    pub session: SessionInfo,
}

/// Non-fatal warning recorded when a registered remote machine could not be queried during `ls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineQueryWarning {
    pub machine: String,
    pub error: String,
}

/// Aggregated session list across the local daemon and all registered remote machines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedSessionList {
    pub sessions: Vec<FederatedSession>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<MachineQueryWarning>,
}

/// Queries sessions from the local daemon and every registered remote machine in the registry,
/// transparently establishing SSH tunnels when a remote machine's local socket is not yet active.
///
/// Offline or unreachable remote machines are recorded in `warnings` rather than failing `wells ls`.
pub async fn list_federated_sessions(
    local_paths: &RuntimePaths,
    include_exited: bool,
) -> Result<FederatedSessionList, CoreError> {
    let exe_path = std::env::current_exe().ok();
    list_federated_sessions_with_exe(exe_path.as_deref(), local_paths, include_exited).await
}

/// Like [`list_federated_sessions`] with an explicit `wells` executable path for transparent
/// background SSH tunnel spawning (`None` disables auto-spawning tunnels).
pub async fn list_federated_sessions_with_exe(
    exe_path: Option<&Path>,
    local_paths: &RuntimePaths,
    include_exited: bool,
) -> Result<FederatedSessionList, CoreError> {
    let mut local_client = DaemonClient::connect(&local_paths.socket_path).await?;
    let local_res = local_client
        .session_list(&SessionListParams { include_exited })
        .await?;

    let mut sessions: Vec<FederatedSession> = local_res
        .sessions
        .into_iter()
        .map(|session| FederatedSession {
            machine: LOCAL_MACHINE_ALIAS.to_owned(),
            session,
        })
        .collect();
    let mut warnings = Vec::new();

    let reg_path = machines_registry_path(local_paths);
    let registry = match MachineRegistry::load(&reg_path) {
        Ok(reg) => reg,
        Err(err) => {
            warnings.push(MachineQueryWarning {
                machine: "registry".to_owned(),
                error: err.to_string(),
            });
            return Ok(FederatedSessionList { sessions, warnings });
        }
    };

    let machines = registry.list();
    if machines.is_empty() {
        return Ok(FederatedSessionList { sessions, warnings });
    }

    let tunnel_timeout = tunnel_connect_timeout_from_env(DEFAULT_LS_TUNNEL_TIMEOUT);
    let exe_owned = exe_path.map(Path::to_path_buf);

    let mut join_set = JoinSet::new();
    for (idx, machine) in machines.into_iter().enumerate() {
        let local_paths_clone = local_paths.clone();
        let exe_clone = exe_owned.clone();
        join_set.spawn(async move {
            if let Err(err) =
                validate_local_socket_not_reserved(&machine.local_socket, &local_paths_clone)
            {
                return (
                    idx,
                    Err(MachineQueryWarning {
                        machine: machine.alias,
                        error: err.to_string(),
                    }),
                );
            }

            if let Some(ref exe) = exe_clone
                && let Err(err) =
                    ensure_machine_tunnel(exe, &local_paths_clone, &machine, tunnel_timeout).await
            {
                return (
                    idx,
                    Err(MachineQueryWarning {
                        machine: machine.alias,
                        error: err.to_string(),
                    }),
                );
            }

            match DaemonClient::connect(&machine.local_socket).await {
                Ok(remote_client) => {
                    let mut remote_client = remote_client.with_timeout(DEFAULT_PROBE_TIMEOUT);
                    match remote_client
                        .session_list(&SessionListParams { include_exited })
                        .await
                    {
                        Ok(res) => {
                            let annotated = res
                                .sessions
                                .into_iter()
                                .map(|session| FederatedSession {
                                    machine: machine.alias.clone(),
                                    session,
                                })
                                .collect::<Vec<_>>();
                            (idx, Ok(annotated))
                        }
                        Err(err) => (
                            idx,
                            Err(MachineQueryWarning {
                                machine: machine.alias,
                                error: err.to_string(),
                            }),
                        ),
                    }
                }
                Err(err) => (
                    idx,
                    Err(MachineQueryWarning {
                        machine: machine.alias,
                        error: err.to_string(),
                    }),
                ),
            }
        });
    }

    let mut ordered_results: Vec<(usize, Result<Vec<FederatedSession>, MachineQueryWarning>)> =
        Vec::new();
    while let Some(joined) = join_set.join_next().await {
        if let Ok(item) = joined {
            ordered_results.push(item);
        }
    }
    ordered_results.sort_by_key(|(idx, _)| *idx);

    for (_, outcome) in ordered_results {
        match outcome {
            Ok(mut remote_sessions) => sessions.append(&mut remote_sessions),
            Err(warn) => warnings.push(warn),
        }
    }

    Ok(FederatedSessionList { sessions, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(root: &Path) -> RuntimePaths {
        RuntimePaths {
            socket_path: root.join("d.sock"),
            pid_path: root.join("daemon.pid"),
            state_dir: root.join("st"),
            log_dir: root.join("lg"),
        }
    }

    #[test]
    fn machine_target_parses_local_remote_and_rejects_malformed() {
        let plain = MachineTarget::parse("worker-1").expect("plain local target");
        assert_eq!(plain.machine, None);
        assert_eq!(plain.machine_name(), "local");
        assert!(!plain.is_remote());
        assert_eq!(plain.session, "worker-1");

        let explicit_local = MachineTarget::parse("LOCAL:dev-shell").expect("explicit local");
        assert_eq!(explicit_local.machine, None);
        assert_eq!(explicit_local.session, "dev-shell");

        let remote = MachineTarget::parse("GPU-Box:claude-1").expect("remote target");
        assert_eq!(remote.machine.as_deref(), Some("gpu-box"));
        assert_eq!(remote.machine_name(), "gpu-box");
        assert!(remote.is_remote());
        assert_eq!(remote.session, "claude-1");

        // Extra colons inside the session portion are preserved verbatim.
        let colon_session = MachineTarget::parse("prod:ns:worker").expect("colon in session");
        assert_eq!(colon_session.machine.as_deref(), Some("prod"));
        assert_eq!(colon_session.session, "ns:worker");

        // Malformed inputs rejected cleanly.
        for bad in [
            "",
            "   ",
            ":worker",
            "prod:",
            "prod:   ",
            "-bad:worker",
            "a/b:w",
        ] {
            assert!(
                MachineTarget::parse(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn alias_validation_and_default_derivation_cover_edge_cases() {
        assert_eq!(
            validate_machine_alias("Prod_01.box").unwrap(),
            "prod_01.box"
        );
        assert!(validate_machine_alias("local").is_err());
        assert!(validate_machine_alias("LOCAL").is_err());
        assert!(validate_machine_alias("").is_err());
        assert!(validate_machine_alias("-leading-dash").is_err());
        assert!(validate_machine_alias("bad/slash").is_err());
        assert!(validate_machine_alias(&"a".repeat(33)).is_err());

        assert_eq!(
            derive_default_alias("alice@gpu-01.internal").unwrap(),
            "gpu-01"
        );
        assert_eq!(derive_default_alias("devbox").unwrap(), "devbox");
        assert!(derive_default_alias("alice@local.dev").is_err());
        assert!(validate_ssh_host("-oProxyCommand=evil").is_err());
        assert!(validate_ssh_host("user@host with space").is_err());
        assert!(validate_ssh_host("user@").is_err());
        assert!(validate_ssh_host("@host").is_err());
    }

    #[test]
    fn ssh_forward_spec_builds_safe_forwarding_command_and_checks_socket_limit() {
        let mut cfg = MachineConfig::new(
            "alice@gpu-01.example.com",
            Some("gpu01"),
            Some(2222),
            Some("/tmp/wells-501/daemon.sock"),
            PathBuf::from("/tmp/w-test/m-gpu01.sock"),
        )
        .expect("valid machine config");
        cfg.extra_ssh_args = vec!["-i".to_owned(), "/tmp/fake_key".to_owned()];

        let spec = SshForwardSpec::from_machine(&cfg).expect("build ssh spec");
        assert_eq!(spec.program, "ssh");
        assert_eq!(
            spec.args,
            vec![
                "-N",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "BatchMode=yes",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "StreamLocalBindUnlink=yes",
                "-p",
                "2222",
                "-L",
                "/tmp/w-test/m-gpu01.sock:/tmp/wells-501/daemon.sock",
                "-i",
                "/tmp/fake_key",
                "--",
                "alice@gpu-01.example.com",
            ]
        );

        // macOS 104-byte socket path limit must be enforced.
        let overlong = PathBuf::from(format!("/tmp/{}/m.sock", "a".repeat(100)));
        assert!(
            MachineConfig::new("alice@host", Some("m"), None, None, overlong).is_err(),
            "overlong local socket must be rejected"
        );
    }

    #[test]
    fn reconnect_backoff_grows_exponentially_caps_and_resets() {
        let mut backoff =
            ReconnectBackoff::new(Duration::from_millis(100), Duration::from_millis(500), 2);
        assert_eq!(backoff.attempt(), 0);
        assert_eq!(backoff.next_delay(), Duration::from_millis(100));
        assert_eq!(backoff.next_delay(), Duration::from_millis(200));
        assert_eq!(backoff.next_delay(), Duration::from_millis(400));
        assert_eq!(backoff.next_delay(), Duration::from_millis(500));
        assert_eq!(backoff.next_delay(), Duration::from_millis(500));
        assert_eq!(backoff.attempt(), 5);

        backoff.reset();
        assert_eq!(backoff.attempt(), 0);
        assert_eq!(backoff.next_delay(), Duration::from_millis(100));
    }

    #[test]
    fn registry_persists_atomically_rejects_duplicates_and_handles_missing_or_corrupt() {
        let root = PathBuf::from(format!("/tmp/w-mreg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let reg_path = root.join("machines.json");

        // Missing file loads as empty registry.
        let mut reg = MachineRegistry::load(&reg_path).expect("missing loads empty");
        assert!(reg.is_empty());

        let m1 = MachineConfig::new(
            "dev@alpha.internal",
            Some("alpha"),
            None,
            None,
            root.join("m-alpha.sock"),
        )
        .unwrap();
        let m2 = MachineConfig::new(
            "dev@beta.internal",
            Some("beta"),
            Some(2200),
            Some("/tmp/wells-beta/daemon.sock"),
            root.join("m-beta.sock"),
        )
        .unwrap();

        reg.add(m1.clone()).expect("add alpha");
        assert!(matches!(
            reg.add(m1.clone()),
            Err(MachineError::DuplicateAlias { .. })
        ));
        reg.add(m2.clone()).expect("add beta");
        reg.save_atomic(&reg_path).expect("save registry");

        let reloaded = MachineRegistry::load(&reg_path).expect("reload registry");
        assert_eq!(reloaded.list(), vec![m1.clone(), m2.clone()]);
        assert_eq!(reloaded.get("ALPHA"), Some(&m1));

        // Target routing resolves remote aliases and falls back to local for unregistered prefixes (M1).
        let paths = test_paths(&root);
        fs::create_dir_all(&paths.state_dir).unwrap();
        reloaded
            .save_atomic(&machines_registry_path(&paths))
            .unwrap();

        let local_res = resolve_socket_for_target(&paths, "worker").unwrap();
        assert!(!local_res.is_remote);
        assert_eq!(local_res.machine, "local");
        assert_eq!(local_res.paths.socket_path, paths.socket_path);
        assert_eq!(local_res.session, "worker");
        assert!(local_res.machine_config.is_none());

        let alpha_res = resolve_socket_for_target(&paths, "alpha:agent-1").unwrap();
        assert!(alpha_res.is_remote);
        assert_eq!(alpha_res.machine, "alpha");
        assert_eq!(alpha_res.paths.socket_path, m1.local_socket);
        assert_eq!(alpha_res.session, "agent-1");
        assert_eq!(alpha_res.machine_config.as_ref(), Some(&m1));

        // Registered machine preserves additional colons in the session name.
        let alpha_colon = resolve_socket_for_target(&paths, "alpha:ns:worker").unwrap();
        assert!(alpha_colon.is_remote);
        assert_eq!(alpha_colon.machine, "alpha");
        assert_eq!(alpha_colon.session, "ns:worker");

        // Unregistered colon prefix falls back verbatim to a local session name (M1).
        for local_colon in [
            "ns:worker",
            "unknown:agent-1",
            "a:b:c",
            "-odd:name",
            "a/b:w",
        ] {
            let res = resolve_socket_for_target(&paths, local_colon).expect("fallback to local");
            assert!(
                !res.is_remote,
                "expected {local_colon:?} to resolve locally"
            );
            assert_eq!(res.machine, "local");
            assert_eq!(res.paths.socket_path, paths.socket_path);
            assert_eq!(res.session, local_colon);
        }

        // Explicit `local:` strips the prefix; empty session after registered/local prefix errors.
        let explicit_local = resolve_socket_for_target(&paths, "LOCAL:ns:worker").unwrap();
        assert!(!explicit_local.is_remote);
        assert_eq!(explicit_local.session, "ns:worker");
        assert!(resolve_socket_for_target(&paths, "alpha:").is_err());
        assert!(resolve_socket_for_target(&paths, "local:").is_err());

        // Corrupt JSON yields explicit CorruptRegistry error.
        fs::write(&reg_path, "{not-valid-json").unwrap();
        assert!(matches!(
            MachineRegistry::load(&reg_path),
            Err(MachineError::CorruptRegistry { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h1_local_socket_collision_relative_and_safe_unlink_guards() {
        use std::os::unix::net::UnixListener;

        let root = PathBuf::from(format!("/tmp/w-mh1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = test_paths(&root);

        // Relative local socket must be rejected.
        for rel in ["m-gpu.sock", "./m-gpu.sock", "sub/m-gpu.sock"] {
            assert!(
                MachineConfig::new(
                    "dev@gpu.example",
                    Some("gpu"),
                    None,
                    None,
                    PathBuf::from(rel)
                )
                .is_err(),
                "expected relative local socket {rel:?} to be rejected"
            );
        }

        // Local daemon socket (direct, non-canonical `..`, or `/private/tmp` alias) and PID file rejected.
        let mut reg = MachineRegistry::new();
        let daemon_sock_cfg = MachineConfig::new(
            "dev@gpu.example",
            Some("gpu"),
            None,
            None,
            paths.socket_path.clone(),
        )
        .unwrap();
        assert!(matches!(
            reg.add_for_runtime(daemon_sock_cfg, &paths),
            Err(MachineError::InvalidLocalSocket { .. })
        ));

        let dotdot_daemon = root.join("sub").join("..").join("d.sock");
        let dotdot_cfg =
            MachineConfig::new("dev@gpu.example", Some("gpu"), None, None, dotdot_daemon).unwrap();
        assert!(matches!(
            reg.add_for_runtime(dotdot_cfg, &paths),
            Err(MachineError::InvalidLocalSocket { .. })
        ));

        let pid_cfg = MachineConfig::new(
            "dev@gpu.example",
            Some("gpu"),
            None,
            None,
            paths.pid_path.clone(),
        )
        .unwrap();
        assert!(matches!(
            reg.add_for_runtime(pid_cfg, &paths),
            Err(MachineError::InvalidLocalSocket { .. })
        ));

        // Duplicate local_socket across two distinct aliases must be rejected.
        let shared = root.join("m-shared.sock");
        let m1 =
            MachineConfig::new("dev@a.example", Some("alpha"), None, None, shared.clone()).unwrap();
        let m2 = MachineConfig::new("dev@b.example", Some("beta"), None, None, shared).unwrap();
        reg.add_for_runtime(m1, &paths).expect("add alpha");
        assert!(matches!(
            reg.add_for_runtime(m2, &paths),
            Err(MachineError::DuplicateLocalSocket { .. })
        ));

        // safe_remove_stale_socket MUST NOT remove regular files, symlinks, or local daemon socket.
        let regular_file = root.join("notes.txt");
        fs::write(&regular_file, b"keep-me").unwrap();
        assert!(matches!(
            safe_remove_stale_socket(&regular_file, Some(&paths.socket_path)),
            Err(MachineError::InvalidLocalSocket { .. })
        ));
        assert_eq!(fs::read(&regular_file).unwrap(), b"keep-me");

        let symlink_path = root.join("link.sock");
        std::os::unix::fs::symlink(&regular_file, &symlink_path).unwrap();
        assert!(matches!(
            safe_remove_stale_socket(&symlink_path, Some(&paths.socket_path)),
            Err(MachineError::InvalidLocalSocket { .. })
        ));
        assert!(fs::symlink_metadata(&symlink_path).is_ok());

        // Real Unix socket matching local daemon socket MUST NOT be deleted.
        let _daemon_listener = UnixListener::bind(&paths.socket_path).unwrap();
        assert!(matches!(
            safe_remove_stale_socket(&paths.socket_path, Some(&paths.socket_path)),
            Err(MachineError::InvalidLocalSocket { .. })
        ));
        assert!(fs::symlink_metadata(&paths.socket_path).is_ok());

        // Real stale Unix socket NOT matching local daemon socket IS safely removed.
        let stale_sock = root.join("m-stale.sock");
        {
            let _listener = UnixListener::bind(&stale_sock).unwrap();
        }
        assert!(fs::symlink_metadata(&stale_sock).is_ok());
        safe_remove_stale_socket(&stale_sock, Some(&paths.socket_path))
            .expect("stale unix socket should be safely removed");
        assert!(fs::symlink_metadata(&stale_sock).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn m2_and_m3_reject_colon_sockets_relative_remote_and_unsafe_ssh_hosts() {
        // M2: remote and local sockets must be absolute and contain no ':'.
        for bad_remote in [
            "daemon.sock",
            "tmp/wells.sock",
            "10.0.0.5:6379",
            "/tmp/a:b/daemon.sock",
            "/tmp/wells/d.sock:80",
        ] {
            assert!(
                MachineConfig::new(
                    "dev@bastion.example",
                    Some("bastion"),
                    None,
                    Some(bad_remote),
                    PathBuf::from("/tmp/w-m2/m-bastion.sock"),
                )
                .is_err(),
                "expected remote socket {bad_remote:?} to be rejected"
            );
        }

        for bad_local in ["m-bastion.sock", "/tmp/a:b/m-bastion.sock", "/tmp/m:1.sock"] {
            assert!(
                MachineConfig::new(
                    "dev@bastion.example",
                    Some("bastion"),
                    None,
                    Some("/tmp/wells/daemon.sock"),
                    PathBuf::from(bad_local),
                )
                .is_err(),
                "expected local socket {bad_local:?} to be rejected"
            );
        }

        // M3: valid hosts (hostname, IPv4, bracketed IPv6, user@host).
        for good_host in [
            "dev@gpu-01.example.com",
            "alice_1.2-ok@10.0.0.5",
            "dev@[::1]",
            "dev@[2001:db8::42]",
            "my_bastion-01",
            "[::1]",
        ] {
            assert!(
                validate_ssh_host(good_host).is_ok(),
                "expected valid host {good_host:?}"
            );
        }

        // M3: reject leading '-' after '@' and shell/ProxyCommand metacharacters.
        for bad_host in [
            "-oProxyCommand=evil",
            "dev@-oFoo=x",
            "dev@-X",
            "dev@$(touch${IFS}/tmp/pwn).corp",
            "dev@`id`.corp",
            "dev@host;id",
            "dev@host%h",
            "dev@host'x",
            "dev@host\"x",
            "user$1@host",
            "user;id@host",
            "-user@host",
            "dev@[::1;id]",
            "dev@[notipv6]",
            "dev@[::1",
            "dev@host/path",
        ] {
            assert!(
                validate_ssh_host(bad_host).is_err(),
                "expected unsafe SSH host {bad_host:?} to be rejected"
            );
        }
    }

    #[test]
    fn machine_qualified_targets_support_local_and_remote_short_addresses() {
        let mut reg = MachineRegistry::new();
        reg.add(
            MachineConfig::new(
                "dev@gpu-box.internal",
                Some("gpu-box"),
                None,
                Some("/tmp/wells/daemon.sock"),
                PathBuf::from("/tmp/w-addr/m-gpu-box.sock"),
            )
            .expect("gpu-box config"),
        )
        .expect("add gpu-box");

        assert_eq!(
            MachineTarget::parse("local:t1").expect("parse local:t1"),
            MachineTarget {
                machine: None,
                session: "t1".to_owned(),
            }
        );
        assert_eq!(
            MachineTarget::parse("gpu-box:t1").expect("parse gpu-box:t1"),
            MachineTarget {
                machine: Some("gpu-box".to_owned()),
                session: "t1".to_owned(),
            }
        );
        assert_eq!(
            MachineTarget::resolve_with_registry("LOCAL:T2", &reg).expect("resolve LOCAL:T2"),
            MachineTarget {
                machine: None,
                session: "T2".to_owned(),
            }
        );
        assert_eq!(
            MachineTarget::resolve_with_registry("gpu-box:t1", &reg).expect("resolve gpu-box:t1"),
            MachineTarget {
                machine: Some("gpu-box".to_owned()),
                session: "t1".to_owned(),
            }
        );
        assert!(MachineTarget::resolve_with_registry("local:", &reg).is_err());
        assert!(MachineTarget::resolve_with_registry("gpu-box:", &reg).is_err());
        // Unregistered prefix with `:` falls back verbatim as local session name.
        assert_eq!(
            MachineTarget::resolve_with_registry("unregistered:t1", &reg)
                .expect("fallback local name"),
            MachineTarget {
                machine: None,
                session: "unregistered:t1".to_owned(),
            }
        );
    }

    #[test]
    fn machine_config_transport_command_is_backward_compatible_and_validated() {
        let legacy_json = r#"{
            "alias": "legacy",
            "host": "dev@legacy.example",
            "remote_socket": "/tmp/wells/daemon.sock",
            "local_socket": "/tmp/w-legacy/m-legacy.sock"
        }"#;
        let legacy: MachineConfig =
            serde_json::from_str(legacy_json).expect("deserialize legacy MachineConfig");
        assert_eq!(legacy.transport_command, None);

        let cfg = MachineConfig::new(
            "dev@ctr.example",
            Some("ctr"),
            None,
            None,
            PathBuf::from("/tmp/w-ctr/m-ctr.sock"),
        )
        .unwrap()
        .with_transport_command(vec![
            "docker".to_owned(),
            "exec".to_owned(),
            "-i".to_owned(),
            "dev-ctr".to_owned(),
            "wells".to_owned(),
            "transport".to_owned(),
            "stdio".to_owned(),
        ])
        .unwrap();

        let serialized = serde_json::to_string(&cfg).expect("serialize MachineConfig");
        let roundtrip: MachineConfig =
            serde_json::from_str(&serialized).expect("roundtrip MachineConfig");
        assert_eq!(roundtrip, cfg);

        let mut reg = MachineRegistry::new();
        reg.add(cfg).expect("valid transport_command accepted");

        let mut bad = legacy;
        bad.alias = "bad".to_owned();
        bad.local_socket = PathBuf::from("/tmp/w-bad/m-bad.sock");
        bad.transport_command = Some(vec!["".to_owned()]);
        assert!(matches!(
            reg.add(bad),
            Err(MachineError::InvalidTransportCommand { .. })
        ));
    }
}

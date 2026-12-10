//! Multi-machine SSH Unix socket forwarding, machine registry, health monitoring,
//! and federated `machine:session` routing (F14).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::watch;
use wells_protocol::{SessionInfo, SessionListParams};

use crate::client::{DaemonClient, probe_daemon};
use crate::error::CoreError;
use crate::paths::{RuntimePaths, validate_socket_path};

/// Reserved alias representing the local `wells-core` daemon.
pub const LOCAL_MACHINE_ALIAS: &str = "local";

/// Default OpenSSH client executable name.
pub const DEFAULT_SSH_BIN: &str = "ssh";

/// Default remote Unix Domain Socket path forwarded over SSH when `--remote-socket` is omitted.
pub const DEFAULT_REMOTE_SOCKET: &str = "/tmp/wells/daemon.sock";

/// Registry filename stored inside `RuntimePaths::state_dir`.
pub const MACHINES_FILE_NAME: &str = "machines.json";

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

    #[error("machine alias {alias:?} already exists")]
    DuplicateAlias { alias: String },

    #[error("machine {alias:?} not found (register it with `wells machine add`)")]
    MachineNotFound { alias: String },

    #[error("invalid machine registry at {path:?}: {reason}")]
    CorruptRegistry { path: PathBuf, reason: String },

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

/// Validates an SSH host specification (`user@host` or `host`), preventing option injection.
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
    if let Some((user, host_part)) = trimmed.split_once('@')
        && (user.is_empty() || host_part.is_empty() || host_part.contains('@'))
    {
        return Err(MachineError::InvalidHost {
            host: raw.to_owned(),
            reason: "expected format <user@host> or <host>".to_owned(),
        });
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
        validate_socket_path(&local_socket)?;

        Ok(Self {
            alias,
            host: valid_host,
            port,
            remote_socket: remote,
            local_socket,
            ssh_bin: None,
            extra_ssh_args: Vec::new(),
        })
    }
}

fn validate_remote_socket(path: &str) -> Result<(), MachineError> {
    if path.is_empty() {
        return Err(MachineError::InvalidRemoteSocket {
            path: path.to_owned(),
            reason: "remote socket path must not be empty".to_owned(),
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
            validate_socket_path(&machine.local_socket)?;
            let mut normalized_cfg = machine;
            normalized_cfg.alias = normalized.clone();
            if registry
                .machines
                .insert(normalized.clone(), normalized_cfg)
                .is_some()
            {
                return Err(MachineError::DuplicateAlias { alias: normalized });
            }
        }
        Ok(registry)
    }

    /// Atomically persists the registry to `path` via a sibling temp file + `rename`.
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

        fs::write(&tmp_path, rendered.as_bytes())?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Inserts a new machine, rejecting duplicate aliases.
    pub fn add(&mut self, config: MachineConfig) -> Result<(), MachineError> {
        let alias = validate_machine_alias(&config.alias)?;
        if self.machines.contains_key(&alias) {
            return Err(MachineError::DuplicateAlias { alias });
        }
        let mut normalized = config;
        normalized.alias = alias.clone();
        self.machines.insert(alias, normalized);
        Ok(())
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
        validate_socket_path(&config.local_socket)?;

        let local_str =
            config
                .local_socket
                .to_str()
                .ok_or_else(|| MachineError::InvalidRemoteSocket {
                    path: config.local_socket.display().to_string(),
                    reason: "local socket path must be valid UTF-8 for ssh -L".to_owned(),
                })?;

        let program = config
            .ssh_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SSH_BIN)
            .to_owned();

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
    pub fn to_tokio_command(&self) -> TokioCommand {
        let mut cmd = TokioCommand::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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

/// Background tunnel & health supervisor with automatic reconnect backoff.
///
/// Supports both:
/// - **SSH Tunnel Mode** (`spawn_ssh_tunnel`): spawns `ssh -N -L`, monitors child exit +
///   `probe_daemon` health, unlinks stale local sockets, and retries with [`ReconnectBackoff`].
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
        let spec = SshForwardSpec::from_machine(&config)?;
        let (health_tx, health_rx) = watch::channel(MachineHealth::Connecting);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run_ssh_tunnel_loop(
            spec,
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

        let _ = health_tx.send(MachineHealth::Connecting);

        // Clean up any stale local socket before starting ssh -N -L.
        if let Some(parent) = spec.local_socket.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        if spec.local_socket.exists() {
            let _ = fs::remove_file(&spec.local_socket);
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
                        let _ = fs::remove_file(&spec.local_socket);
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

        let _ = fs::remove_file(&spec.local_socket);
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
    /// Session target string stripped of the `machine:` prefix.
    pub session: String,
}

/// Resolves `raw_target` (`<session>`, `local:<session>`, or `<machine>:<session>`) into
/// the destination [`RuntimePaths`] and stripped session target.
pub fn resolve_socket_for_target(
    local_paths: &RuntimePaths,
    raw_target: &str,
) -> Result<ResolvedMachineTarget, MachineError> {
    let parsed = MachineTarget::parse(raw_target)?;
    match parsed.machine {
        None => Ok(ResolvedMachineTarget {
            machine: LOCAL_MACHINE_ALIAS.to_owned(),
            is_remote: false,
            paths: local_paths.clone(),
            session: parsed.session,
        }),
        Some(alias) => {
            let registry = MachineRegistry::load(&machines_registry_path(local_paths))?;
            let config = registry
                .get(&alias)
                .ok_or_else(|| MachineError::MachineNotFound {
                    alias: alias.clone(),
                })?;
            validate_socket_path(&config.local_socket)?;
            let mut remote_paths = local_paths.clone();
            remote_paths.socket_path = config.local_socket.clone();
            remote_paths.pid_path = crate::paths::pid_path_for_socket(&config.local_socket);
            Ok(ResolvedMachineTarget {
                machine: alias,
                is_remote: true,
                paths: remote_paths,
                session: parsed.session,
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

/// Queries sessions from the local daemon and every registered remote machine in the registry.
///
/// Unreachable remote machines are recorded in `warnings` rather than failing the local listing.
pub async fn list_federated_sessions(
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

    for machine in registry.list() {
        match DaemonClient::connect(&machine.local_socket).await {
            Ok(mut remote_client) => {
                match remote_client
                    .session_list(&SessionListParams { include_exited })
                    .await
                {
                    Ok(res) => {
                        for session in res.sessions {
                            sessions.push(FederatedSession {
                                machine: machine.alias.clone(),
                                session,
                            });
                        }
                    }
                    Err(err) => {
                        warnings.push(MachineQueryWarning {
                            machine: machine.alias,
                            error: err.to_string(),
                        });
                    }
                }
            }
            Err(err) => {
                warnings.push(MachineQueryWarning {
                    machine: machine.alias,
                    error: err.to_string(),
                });
            }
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

        // Target routing resolves remote aliases and rejects unknown aliases.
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

        let alpha_res = resolve_socket_for_target(&paths, "alpha:agent-1").unwrap();
        assert!(alpha_res.is_remote);
        assert_eq!(alpha_res.machine, "alpha");
        assert_eq!(alpha_res.paths.socket_path, m1.local_socket);
        assert_eq!(alpha_res.session, "agent-1");

        assert!(matches!(
            resolve_socket_for_target(&paths, "unknown:agent-1"),
            Err(MachineError::MachineNotFound { .. })
        ));

        // Corrupt JSON yields explicit CorruptRegistry error.
        fs::write(&reg_path, "{not-valid-json").unwrap();
        assert!(matches!(
            MachineRegistry::load(&reg_path),
            Err(MachineError::CorruptRegistry { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }
}

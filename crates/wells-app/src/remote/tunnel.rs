//! Reaching a remote daemon through the shared `wells machine connect` tunnel (ADR-0009/0024).

use std::path::PathBuf;
use std::time::Duration;

use wells_core::{
    DEFAULT_TUNNEL_ENSURE_TIMEOUT, MachineConfig, MachineError, MachineRegistry, RuntimePaths,
    VersionCheck, check_daemon_version, ensure_machine_tunnel, machines_registry_path,
    pid_path_for_socket, validate_local_socket_not_reserved,
};
use wells_protocol::ServerStatusResult;

/// Everything a backend worker needs to keep a remote machine link alive.
#[derive(Debug, Clone)]
pub struct RemoteLinkConfig {
    pub machine: MachineConfig,
    pub local_paths: RuntimePaths,
    pub wells_bin: PathBuf,
    pub tunnel_timeout: Duration,
}

impl RemoteLinkConfig {
    pub fn new(machine: MachineConfig, local_paths: RuntimePaths, wells_bin: PathBuf) -> Self {
        Self {
            machine,
            local_paths,
            wells_bin,
            tunnel_timeout: DEFAULT_TUNNEL_ENSURE_TIMEOUT,
        }
    }

    pub fn alias(&self) -> &str {
        &self.machine.alias
    }

    /// Runtime paths whose socket is the machine's forwarded local socket.
    pub fn remote_paths(&self) -> RuntimePaths {
        let mut paths = self.local_paths.clone();
        paths.socket_path = self.machine.local_socket.clone();
        paths.pid_path = pid_path_for_socket(&self.machine.local_socket);
        paths
    }
}

/// Loads a registered machine, mapping registry problems to user-facing errors.
pub fn load_machine(local_paths: &RuntimePaths, alias: &str) -> Result<MachineConfig, String> {
    let registry = MachineRegistry::load(&machines_registry_path(local_paths))
        .map_err(|err| format!("Cannot read machine registry: {err}"))?;
    let config = registry.get(alias.trim()).cloned().ok_or_else(|| {
        format!(
            "Unknown machine `{}`. Register it with `wells machine add` or pick another Space machine.",
            alias.trim()
        )
    })?;
    validate_local_socket_not_reserved(&config.local_socket, local_paths)
        .map_err(|err| format!("Machine `{}` is misconfigured: {err}", config.alias))?;
    Ok(config)
}

/// Makes sure the forwarded socket answers, starting the shared tunnel supervisor if needed.
pub async fn prepare_remote_link(config: &RemoteLinkConfig) -> Result<(), String> {
    ensure_machine_tunnel(
        &config.wells_bin,
        &config.local_paths,
        &config.machine,
        config.tunnel_timeout,
    )
    .await
    .map_err(|err| describe_tunnel_error(&config.machine.alias, &err))
}

fn describe_tunnel_error(alias: &str, err: &MachineError) -> String {
    match err {
        MachineError::TunnelUnavailable { reason, .. } => {
            format!("Tunnel to {alias} unavailable: {reason}")
        }
        other => format!("Cannot reach {alias}: {other}"),
    }
}

/// Rejects a remote daemon speaking a different wire protocol.
pub fn check_remote_protocol(alias: &str, status: &ServerStatusResult) -> Result<(), String> {
    match check_daemon_version(status) {
        VersionCheck::ProtocolMismatch { cli, daemon } => Err(format!(
            "Protocol mismatch with {alias}: remote daemon speaks {} (wells {}), this app speaks {} \
             (wells {}). Run `wells machine upgrade {alias}`.",
            daemon.protocol, daemon.binary, cli.protocol, cli.binary
        )),
        VersionCheck::Compatible | VersionCheck::BinaryMismatch { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use wells_core::{BINARY_VERSION, MachineRegistry};
    use wells_protocol::PROTOCOL_VERSION;

    use super::*;

    fn status(protocol: &str) -> ServerStatusResult {
        ServerStatusResult {
            protocol_version: protocol.to_owned(),
            server_version: BINARY_VERSION.to_owned(),
            binary_version: BINARY_VERSION.to_owned(),
            pid: 1,
            uptime_ms: 0,
            session_count: 0,
            running_session_count: 0,
            socket_path: String::new(),
        }
    }

    fn paths(root: &std::path::Path) -> RuntimePaths {
        RuntimePaths {
            socket_path: root.join("d.sock"),
            pid_path: root.join("daemon.pid"),
            state_dir: root.join("state"),
            log_dir: root.join("log"),
        }
    }

    #[test]
    fn protocol_mismatch_is_a_hard_error_with_upgrade_hint() {
        assert!(check_remote_protocol("gpu", &status(PROTOCOL_VERSION)).is_ok());
        let err = check_remote_protocol("gpu", &status("99.0.0")).unwrap_err();
        assert!(err.contains("Protocol mismatch with gpu"));
        assert!(err.contains("wells machine upgrade gpu"));
    }

    #[test]
    fn unknown_alias_names_the_machine_and_the_fix() {
        let dir = std::env::temp_dir().join(format!("wells-f44-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = load_machine(&paths(&dir), "nope").unwrap_err();
        assert!(err.contains("Unknown machine `nope`"));
        assert!(err.contains("wells machine add"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registered_machine_resolves_to_its_forwarded_socket() {
        let dir = std::env::temp_dir().join(format!("wells-f44-known-{}", std::process::id()));
        let local = paths(&dir);
        std::fs::create_dir_all(&local.state_dir).unwrap();
        let mut registry = MachineRegistry::new();
        let machine = MachineConfig::new(
            "dev@gpu.example",
            Some("gpu"),
            None,
            None,
            dir.join("m-gpu.sock"),
        )
        .unwrap();
        registry.add(machine).unwrap();
        registry
            .save_atomic(&machines_registry_path(&local))
            .unwrap();
        let loaded = load_machine(&local, "GPU").unwrap();
        let link = RemoteLinkConfig::new(loaded, local.clone(), PathBuf::from("wells"));
        assert_eq!(link.alias(), "gpu");
        assert_eq!(link.remote_paths().socket_path, dir.join("m-gpu.sock"));
        assert_eq!(link.remote_paths().state_dir, local.state_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

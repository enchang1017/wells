//! CLI ↔ daemon protocol / binary version comparison and upgrade warnings.

use wells_protocol::{PROTOCOL_VERSION, ServerStatusResult};

/// Version of the running `wells` binary: crate version plus the git build id when known.
pub const BINARY_VERSION: &str = env!("WELLS_BINARY_VERSION");

/// Command suggested to replace a stale daemon with the current binary.
pub const DAEMON_RESTART_HINT: &str = "wells server stop && wells server start";

/// Version pair advertised by one side of the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInfo {
    /// Wire protocol version.
    pub protocol: String,
    /// Binary / crate version.
    pub binary: String,
}

impl VersionInfo {
    /// Versions compiled into this binary.
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL_VERSION.to_owned(),
            binary: BINARY_VERSION.to_owned(),
        }
    }

    /// Versions advertised by a daemon's `server.status`, falling back to `server_version`
    /// when an older daemon omits `binary_version`.
    pub fn from_status(status: &ServerStatusResult) -> Self {
        let binary = if status.binary_version.trim().is_empty() {
            status.server_version.trim()
        } else {
            status.binary_version.trim()
        };
        Self {
            protocol: status.protocol_version.trim().to_owned(),
            binary: binary.to_owned(),
        }
    }
}

/// Outcome of comparing CLI and daemon versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionCheck {
    /// Protocol and binary versions are identical.
    Compatible,
    /// Same protocol, different binary: works, but the daemon has not been upgraded.
    BinaryMismatch {
        /// CLI side.
        cli: VersionInfo,
        /// Daemon side.
        daemon: VersionInfo,
    },
    /// Different wire protocol: requests may fail or be misinterpreted.
    ProtocolMismatch {
        /// CLI side.
        cli: VersionInfo,
        /// Daemon side.
        daemon: VersionInfo,
    },
}

/// Compares CLI and daemon versions (exact string equality after trimming).
pub fn compare_versions(cli: &VersionInfo, daemon: &VersionInfo) -> VersionCheck {
    if cli.protocol.trim() != daemon.protocol.trim() {
        VersionCheck::ProtocolMismatch {
            cli: cli.clone(),
            daemon: daemon.clone(),
        }
    } else if cli.binary.trim() != daemon.binary.trim() {
        VersionCheck::BinaryMismatch {
            cli: cli.clone(),
            daemon: daemon.clone(),
        }
    } else {
        VersionCheck::Compatible
    }
}

/// Compares this binary's versions against a daemon's `server.status` response.
pub fn check_daemon_version(status: &ServerStatusResult) -> VersionCheck {
    compare_versions(&VersionInfo::current(), &VersionInfo::from_status(status))
}

/// Formats a single-line, actionable warning for a mismatch (`None` when compatible).
pub fn format_version_warning(check: &VersionCheck) -> Option<String> {
    match check {
        VersionCheck::Compatible => None,
        VersionCheck::BinaryMismatch { cli, daemon } => Some(format!(
            "warning: wells CLI version {} differs from running daemon version {} \
             (protocol {} is compatible); restart the daemon to finish upgrading: {}",
            cli.binary, daemon.binary, cli.protocol, DAEMON_RESTART_HINT
        )),
        VersionCheck::ProtocolMismatch { cli, daemon } => Some(format!(
            "warning: wells CLI protocol {} does not match running daemon protocol {} \
             (CLI {}, daemon {}); requests may fail until you restart the daemon: {}",
            cli.protocol, daemon.protocol, cli.binary, daemon.binary, DAEMON_RESTART_HINT
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(protocol: &str, binary: &str) -> VersionInfo {
        VersionInfo {
            protocol: protocol.to_owned(),
            binary: binary.to_owned(),
        }
    }

    fn status(protocol: &str, server: &str, binary: &str) -> ServerStatusResult {
        ServerStatusResult {
            protocol_version: protocol.to_owned(),
            server_version: server.to_owned(),
            binary_version: binary.to_owned(),
            pid: 1,
            uptime_ms: 0,
            session_count: 0,
            running_session_count: 0,
            socket_path: "/tmp/w/d.sock".to_owned(),
        }
    }

    #[test]
    fn identical_versions_are_compatible_ignoring_whitespace() {
        assert_eq!(
            compare_versions(&v("0.1.0", "0.1.0"), &v(" 0.1.0", "0.1.0\n")),
            VersionCheck::Compatible
        );
    }

    #[test]
    fn binary_only_difference_is_binary_mismatch() {
        let check = compare_versions(&v("0.1.0", "0.2.0"), &v("0.1.0", "0.1.0"));
        assert!(matches!(check, VersionCheck::BinaryMismatch { .. }));
    }

    #[test]
    fn protocol_difference_wins_over_binary_difference() {
        for daemon in [v("0.2.0", "0.1.0"), v("0.2.0", "0.9.9")] {
            let check = compare_versions(&v("0.1.0", "0.1.0"), &daemon);
            assert!(
                matches!(check, VersionCheck::ProtocolMismatch { .. }),
                "{daemon:?}"
            );
        }
    }

    #[test]
    fn from_status_prefers_binary_version_and_falls_back_to_server_version() {
        assert_eq!(
            VersionInfo::from_status(&status("0.1.0", "0.0.9", "0.1.1")),
            v("0.1.0", "0.1.1")
        );
        assert_eq!(
            VersionInfo::from_status(&status("0.1.0", "0.0.9", "  ")),
            v("0.1.0", "0.0.9")
        );
    }

    #[test]
    fn current_status_is_compatible_with_this_binary() {
        let check = check_daemon_version(&status(PROTOCOL_VERSION, BINARY_VERSION, BINARY_VERSION));
        assert_eq!(check, VersionCheck::Compatible);
        assert_eq!(format_version_warning(&check), None);
    }

    #[test]
    fn missing_binary_version_from_old_daemon_uses_server_version() {
        let json = serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "server_version": "0.0.1",
            "pid": 1, "uptime_ms": 0, "session_count": 0,
            "running_session_count": 0, "socket_path": "/tmp/w/d.sock"
        });
        let old: ServerStatusResult = serde_json::from_value(json).expect("old status");
        assert_eq!(old.binary_version, "");
        match check_daemon_version(&old) {
            VersionCheck::BinaryMismatch { daemon, .. } => assert_eq!(daemon.binary, "0.0.1"),
            other => panic!("expected binary mismatch, got {other:?}"),
        }
    }

    #[test]
    fn binary_mismatch_warning_names_both_versions_and_restart_hint() {
        let check = compare_versions(&v("0.1.0", "0.2.0"), &v("0.1.0", "0.1.0"));
        let msg = format_version_warning(&check).expect("warning");
        assert_eq!(
            msg,
            "warning: wells CLI version 0.2.0 differs from running daemon version 0.1.0 \
             (protocol 0.1.0 is compatible); restart the daemon to finish upgrading: \
             wells server stop && wells server start"
        );
        assert!(!msg.contains('\n'));
    }

    #[test]
    fn protocol_mismatch_warning_names_protocols_binaries_and_restart_hint() {
        let check = compare_versions(&v("0.1.0", "0.1.0"), &v("9.0.0", "9.1.0"));
        let msg = format_version_warning(&check).expect("warning");
        assert_eq!(
            msg,
            "warning: wells CLI protocol 0.1.0 does not match running daemon protocol 9.0.0 \
             (CLI 0.1.0, daemon 9.1.0); requests may fail until you restart the daemon: \
             wells server stop && wells server start"
        );
    }
}

//! App ↔ daemon build comparison and the warning shown when they differ.

use wells_core::{VersionCheck, check_daemon_version};
use wells_protocol::ServerStatusResult;

/// Command that replaces a stale daemon with the one bundled next to this app.
pub const DAEMON_RESTART_COMMAND: &str = "wells server stop --force";

/// Returns the warning to show for a daemon's `server.status`, or `None` when builds match.
pub fn daemon_version_warning(status: &ServerStatusResult) -> Option<String> {
    format_app_version_warning(&check_daemon_version(status))
}

/// Formats the app-facing mismatch warning for a version comparison.
pub fn format_app_version_warning(check: &VersionCheck) -> Option<String> {
    match check {
        VersionCheck::Compatible => None,
        VersionCheck::BinaryMismatch { cli, daemon } => Some(format!(
            "Daemon is a different build ({}) than this app ({}). Teams and new features may \
             misbehave — run `{DAEMON_RESTART_COMMAND}` and reopen Wells.",
            daemon.binary, cli.binary
        )),
        VersionCheck::ProtocolMismatch { cli, daemon } => Some(format!(
            "Daemon protocol {} does not match this app's protocol {} (daemon {}, app {}). \
             Run `{DAEMON_RESTART_COMMAND}` and reopen Wells.",
            daemon.protocol, cli.protocol, daemon.binary, cli.binary
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_core::{BINARY_VERSION, VersionInfo};
    use wells_protocol::PROTOCOL_VERSION;

    fn status(protocol: &str, binary: &str) -> ServerStatusResult {
        ServerStatusResult {
            protocol_version: protocol.to_owned(),
            server_version: binary.to_owned(),
            binary_version: binary.to_owned(),
            pid: 1,
            uptime_ms: 0,
            session_count: 0,
            running_session_count: 0,
            socket_path: String::new(),
        }
    }

    #[test]
    fn matching_build_has_no_warning() {
        assert_eq!(
            daemon_version_warning(&status(PROTOCOL_VERSION, BINARY_VERSION)),
            None
        );
    }

    #[test]
    fn different_build_names_both_versions_and_restart_command() {
        let warning = daemon_version_warning(&status(PROTOCOL_VERSION, "0.1.0+0000000000"))
            .expect("binary mismatch must warn");
        assert!(warning.contains("0.1.0+0000000000"));
        assert!(warning.contains(BINARY_VERSION));
        assert!(warning.contains(DAEMON_RESTART_COMMAND));
    }

    #[test]
    fn protocol_mismatch_names_both_protocols() {
        let check = VersionCheck::ProtocolMismatch {
            cli: VersionInfo {
                protocol: "1.0.0".into(),
                binary: "a".into(),
            },
            daemon: VersionInfo {
                protocol: "0.9.0".into(),
                binary: "b".into(),
            },
        };
        let warning = format_app_version_warning(&check).expect("protocol mismatch must warn");
        assert!(warning.contains("0.9.0") && warning.contains("1.0.0"));
    }
}

//! App ↔ daemon build comparison and the warning shown when they differ.

use wells_core::{VersionCheck, check_daemon_version};
use wells_protocol::ServerStatusResult;

/// Command that replaces a stale daemon with the one bundled next to this app.
pub const DAEMON_RESTART_COMMAND: &str = "wells server stop --force";

/// Returns the warning to show for a daemon's `server.status`, or `None` when builds match.
pub fn daemon_version_warning(status: &ServerStatusResult) -> Option<String> {
    format_app_version_warning(&check_daemon_version(status))
}

/// Like [`daemon_version_warning`] for the local daemon, pointing at the in-app restart button.
pub fn local_daemon_version_warning(status: &ServerStatusResult) -> Option<String> {
    format_local_version_warning(&check_daemon_version(status))
}

/// Formats the app-facing mismatch warning for a version comparison.
pub fn format_app_version_warning(check: &VersionCheck) -> Option<String> {
    describe_mismatch(check)
        .map(|text| format!("{text} Run `{DAEMON_RESTART_COMMAND}` and reopen Wells."))
}

/// Formats the local mismatch warning shown next to the Restart daemon button (F88).
pub fn format_local_version_warning(check: &VersionCheck) -> Option<String> {
    describe_mismatch(check).map(|text| {
        format!("{text} Click Restart daemon, or run `{DAEMON_RESTART_COMMAND}` and reopen Wells.")
    })
}

fn describe_mismatch(check: &VersionCheck) -> Option<String> {
    match check {
        VersionCheck::Compatible => None,
        VersionCheck::BinaryMismatch { cli, daemon } => Some(format!(
            "Daemon is a different build ({}) than this app ({}). Teams and new features may \
             misbehave.",
            daemon.binary, cli.binary
        )),
        VersionCheck::ProtocolMismatch { cli, daemon } => Some(format!(
            "Daemon protocol {} does not match this app's protocol {} (daemon {}, app {}).",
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

    #[test]
    fn local_warning_mentions_the_button_and_keeps_the_cli_fallback() {
        let warning = local_daemon_version_warning(&status(PROTOCOL_VERSION, "0.1.0+0000000000"))
            .expect("binary mismatch must warn");
        assert!(warning.contains("Click Restart daemon"));
        assert!(warning.contains(DAEMON_RESTART_COMMAND));
        let remote = daemon_version_warning(&status(PROTOCOL_VERSION, "0.1.0+0000000000"))
            .expect("binary mismatch must warn");
        assert!(!remote.contains("Restart daemon"));
        assert_eq!(
            local_daemon_version_warning(&status(PROTOCOL_VERSION, BINARY_VERSION)),
            None
        );
    }
}

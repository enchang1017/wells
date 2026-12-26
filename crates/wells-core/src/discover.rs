use serde::{Deserialize, Serialize};
use wells_protocol::{PROTOCOL_VERSION, ProcessState, ServerStatusResult, SessionInfo};

use crate::handshake::{VersionCheck, VersionInfo, compare_versions, format_version_warning};

pub const OWNER_LABEL: &str = "wells.owner";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverReport {
    pub cli: DiscoverCli,
    pub protocol_version: String,
    pub daemon: DiscoverDaemon,
    pub state_dir: String,
    pub caller: DiscoverCaller,
    pub agents: Vec<DiscoverAgent>,
    pub sessions: Vec<DiscoverSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCli {
    pub path: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverDaemon {
    pub running: bool,
    pub socket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCaller {
    pub in_wells_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverAgent {
    pub kind: String,
    pub binary: String,
    pub on_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSession {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverInput {
    pub cli_path: String,
    pub cli_version: String,
    pub socket: String,
    pub state_dir: String,
    pub status: Result<ServerStatusResult, String>,
    pub sessions: Vec<SessionInfo>,
    pub env_session_id: Option<String>,
    pub agents: Vec<DiscoverAgent>,
}

pub fn assemble_discover_report(input: DiscoverInput) -> DiscoverReport {
    let DiscoverInput {
        cli_path,
        cli_version,
        socket,
        state_dir,
        status,
        sessions,
        env_session_id,
        agents,
    } = input;
    let cli_info = VersionInfo {
        protocol: PROTOCOL_VERSION.to_owned(),
        binary: cli_version.clone(),
    };
    let (daemon, sessions) = match status {
        Ok(status) => (
            running_daemon(&cli_info, &status, socket),
            sessions.iter().map(discover_session).collect(),
        ),
        Err(reason) => (stopped_daemon(socket, reason), Vec::new()),
    };
    let session_id = env_session_id.filter(|id| !id.trim().is_empty());
    DiscoverReport {
        cli: DiscoverCli {
            path: cli_path,
            version: cli_version,
        },
        protocol_version: PROTOCOL_VERSION.to_owned(),
        daemon,
        state_dir,
        caller: DiscoverCaller {
            in_wells_session: session_id.is_some(),
            session_id,
        },
        agents: agents.into_iter().filter(|a| a.kind != "shell").collect(),
        sessions,
    }
}

fn running_daemon(
    cli: &VersionInfo,
    status: &ServerStatusResult,
    socket: String,
) -> DiscoverDaemon {
    let daemon_info = VersionInfo::from_status(status);
    let check = compare_versions(cli, &daemon_info);
    DiscoverDaemon {
        running: true,
        socket,
        version: Some(daemon_info.binary.clone()),
        protocol_version: Some(daemon_info.protocol.clone()),
        compatible: Some(!matches!(check, VersionCheck::ProtocolMismatch { .. })),
        hint: format_version_warning(&check),
    }
}

fn stopped_daemon(socket: String, reason: String) -> DiscoverDaemon {
    let reason = reason.trim();
    DiscoverDaemon {
        running: false,
        socket,
        version: None,
        protocol_version: None,
        compatible: None,
        hint: (!reason.is_empty()).then(|| reason.to_owned()),
    }
}

fn discover_session(info: &SessionInfo) -> DiscoverSession {
    let state = match info.process {
        ProcessState::Exited { .. } => "exited".to_owned(),
        _ => info.status.state.as_str().to_owned(),
    };
    DiscoverSession {
        id: info.id.as_str().to_owned(),
        address: info.address.clone(),
        name: info.name.clone(),
        state,
        owner: info.labels.get(OWNER_LABEL).cloned(),
    }
}

#[cfg(test)]
#[path = "discover_tests.rs"]
mod tests;

use std::path::Path;

use serde::{Deserialize, Serialize};
use wells_protocol::{
    PROTOCOL_VERSION, ProcessState, ServerStatusResult, SessionInfo, SessionListParams,
};

use crate::adapters::AgentRegistry;
use crate::client::DaemonClient;
use crate::error::CoreError;
use crate::handshake::{
    BINARY_VERSION, VersionCheck, VersionInfo, compare_versions, format_version_warning,
};
use crate::paths::RuntimePaths;
use crate::recovery::resolve_executable_in_path;

pub const OWNER_LABEL: &str = "wells.owner";
const ENV_SESSION_ID: &str = "WELLS_SESSION_ID";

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

struct DaemonView {
    status: Result<ServerStatusResult, String>,
    sessions: Vec<SessionInfo>,
    list_error: Option<String>,
}

pub async fn collect_discover_report(paths: &RuntimePaths) -> DiscoverReport {
    let view = query_daemon(&paths.socket_path).await;
    let path_env = std::env::var("PATH").ok();
    let report = assemble_discover_report(DiscoverInput {
        cli_path: std::env::current_exe().map_or_else(
            |_| "wells".to_owned(),
            |path| path.to_string_lossy().into_owned(),
        ),
        cli_version: BINARY_VERSION.to_owned(),
        socket: paths.socket_path.to_string_lossy().into_owned(),
        state_dir: paths.state_dir.to_string_lossy().into_owned(),
        status: view.status,
        sessions: view.sessions,
        env_session_id: std::env::var(ENV_SESSION_ID).ok(),
        agents: registry_agents(&AgentRegistry::load_default(), path_env.as_deref()),
    });
    let hint = report.daemon.hint.clone().or(view.list_error);
    DiscoverReport {
        daemon: DiscoverDaemon {
            hint,
            ..report.daemon
        },
        ..report
    }
}

async fn query_daemon(socket: &Path) -> DaemonView {
    let (mut client, status) = match connect_with_status(socket).await {
        Ok(found) => found,
        Err(err) => {
            return DaemonView {
                status: Err(err.to_string()),
                sessions: Vec::new(),
                list_error: None,
            };
        }
    };
    let (sessions, list_error) = match client.session_list(&SessionListParams::default()).await {
        Ok(list) => (list.sessions, None),
        Err(err) => (Vec::new(), Some(format!("cannot list sessions: {err}"))),
    };
    DaemonView {
        status: Ok(status),
        sessions,
        list_error,
    }
}

async fn connect_with_status(
    socket: &Path,
) -> Result<(DaemonClient, ServerStatusResult), CoreError> {
    let mut client = DaemonClient::connect(socket).await?;
    let status = client.status().await?;
    Ok((client, status))
}

fn registry_agents(registry: &AgentRegistry, path_env: Option<&str>) -> Vec<DiscoverAgent> {
    registry
        .list()
        .iter()
        .map(|adapter| DiscoverAgent {
            kind: adapter.kind.to_string(),
            binary: adapter.cli_binary.clone(),
            on_path: resolve_executable_in_path(&adapter.cli_binary, path_env),
        })
        .collect()
}

#[cfg(test)]
#[path = "discover_tests.rs"]
mod tests;

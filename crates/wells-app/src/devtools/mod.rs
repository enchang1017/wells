//! Dev Tools panel data (F57, ADR-0044), without GPUI: a read-only Kubernetes view through the
//! user's `kubectl`, local listening ports and Docker containers, machine resources and Wells
//! session process trees, and Wells/user log tails. Every command passes [`policy::check_argv`]
//! and runs through [`runner::run_tool`]; every text shown passes [`redact`].

pub mod config;
pub mod kube;
pub mod kube_load;
pub mod local;
pub mod logs;
pub mod policy;
pub mod redact;
pub mod resources;
pub mod runner;

#[cfg(test)]
mod tests;

pub use config::{
    CONFIG_FILE, DevSource, DevToolsConfig, LinkEntry, LoadedConfig, LogFileEntry, config_path,
    load_config, save_config,
};
pub use kube::{
    DEFAULT_NAMESPACE, Deployment, KubeEvent, KubeTarget, Pod, Service, format_age,
    parse_deployments, parse_events, parse_namespaces, parse_pods, parse_secret_names,
    parse_services,
};
pub use kube_load::{
    DescribeKind, KubeContexts, KubeSnapshot, load_contexts, load_describe, load_pod_logs,
    load_snapshot,
};
pub use local::{
    Container, ListeningPort, load_container_inspect, load_container_logs, load_containers,
    load_ports, localhost_url, parse_docker_ps, parse_lsof,
};
pub use logs::{LOG_TAIL_LINES, LogFile, filter_lines, list_log_files, tail_file};
pub use policy::{Tool, check_argv};
pub use resources::{
    MachineStats, ProcRow, ResourceSnapshot, SessionRoot, SessionTree, format_bytes,
    load_resources, parse_ps, process_tree,
};
pub use runner::{DevToolsEnv, ToolFailure, run_tool};

/// What a source shows when it cannot show data: each is a plain grey state in the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceStatus {
    Disabled,
    NoTool(String),
    NoConfig(String),
    Denied(String),
    Unreachable(String),
    Cancelled,
    Failed(String),
}

impl SourceStatus {
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Disabled => "off",
            Self::NoTool(_) => "not_installed",
            Self::NoConfig(_) => "no_config",
            Self::Denied(_) => "forbidden",
            Self::Unreachable(_) => "unreachable",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Disabled => "Off. Nothing runs until you enable this source.".to_owned(),
            Self::NoTool(name) => format!("{name} is not installed or not on your login PATH."),
            Self::NoConfig(detail) => format!("No usable kubeconfig: {detail}"),
            Self::Denied(detail) => format!("Not allowed (RBAC): {detail}"),
            Self::Unreachable(detail) => format!("Unreachable: {detail}"),
            Self::Cancelled => "Cancelled.".to_owned(),
            Self::Failed(detail) => format!("Failed: {detail}"),
        }
    }
}

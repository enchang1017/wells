//! Blocking, cancellable loaders for the cluster view. One failing resource (for example RBAC
//! forbids listing secrets) only greys that section; a cluster that cannot be reached stops the
//! whole load so the user is not left waiting through every timeout.

use super::SourceStatus;
use super::kube::{
    Deployment, KubeEvent, KubeTarget, Pod, Service, contexts_argv, current_context_argv,
    parse_deployments, parse_events, parse_json, parse_namespaces, parse_pods, parse_secret_names,
    parse_services,
};
use super::policy::{MAX_TAIL, Tool, is_context_name, is_kube_name};
use super::redact::{redact_describe, redact_line};
use super::runner::{DevToolsEnv, ToolFailure, kube_status, run_tool};
use crate::review::CancelToken;

pub type Section<T> = Result<Vec<T>, SourceStatus>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KubeContexts {
    pub names: Vec<String>,
    pub current: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeSnapshot {
    pub target: KubeTarget,
    pub namespaces: Section<String>,
    pub pods: Section<Pod>,
    pub deployments: Section<Deployment>,
    pub services: Section<Service>,
    pub events: Section<KubeEvent>,
    pub secrets: Section<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescribeKind {
    Pod,
    Deployment,
    Service,
}

impl DescribeKind {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Pod => "pod",
            Self::Deployment => "deployment",
            Self::Service => "service",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "pod" | "pods" => Ok(Self::Pod),
            "deployment" | "deployments" => Ok(Self::Deployment),
            "service" | "services" => Ok(Self::Service),
            other => Err(format!(
                "cannot describe `{other}`: use pod, deployment or service"
            )),
        }
    }
}

fn kubectl(
    env: &DevToolsEnv,
    argv: &[String],
    cancel: &CancelToken,
) -> Result<String, ToolFailure> {
    run_tool(env, Tool::Kubectl, argv, cancel).map(|out| out.stdout)
}

/// Lists kubeconfig contexts. Refuses to run when no kubeconfig file exists.
/// Refuses before any process starts when `kubectl` or a kubeconfig file is missing.
pub fn preflight(env: &DevToolsEnv) -> Result<(), SourceStatus> {
    if env.locate(Tool::Kubectl).is_none() {
        return Err(SourceStatus::NoTool("kubectl".to_owned()));
    }
    if env.has_kubeconfig() {
        return Ok(());
    }
    let shown: Vec<String> = env
        .kubeconfig_paths()
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    Err(SourceStatus::NoConfig(format!(
        "no kubeconfig at {}",
        if shown.is_empty() {
            "~/.kube/config".to_owned()
        } else {
            shown.join(", ")
        }
    )))
}

pub fn load_contexts(
    env: &DevToolsEnv,
    cancel: &CancelToken,
) -> Result<KubeContexts, SourceStatus> {
    preflight(env)?;
    let names: Vec<String> = kubectl(env, &contexts_argv(), cancel)
        .map_err(|f| kube_status(&f))?
        .lines()
        .map(str::trim)
        .filter(|n| is_context_name(n))
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        return Err(SourceStatus::NoConfig(
            "the kubeconfig has no contexts".to_owned(),
        ));
    }
    let current = kubectl(env, &current_context_argv(), cancel)
        .ok()
        .map(|c| c.trim().to_owned())
        .filter(|c| names.contains(c));
    Ok(KubeContexts { names, current })
}

fn is_fatal(status: &SourceStatus) -> bool {
    !matches!(status, SourceStatus::Denied(_) | SourceStatus::Failed(_))
}

fn get_json(
    env: &DevToolsEnv,
    target: &KubeTarget,
    resource: &str,
    cancel: &CancelToken,
) -> Result<serde_json::Value, SourceStatus> {
    let raw = kubectl(env, &target.get_argv(resource), cancel).map_err(|f| kube_status(&f))?;
    parse_json(&raw).map_err(SourceStatus::Failed)
}

fn section<T>(
    result: Result<Vec<T>, SourceStatus>,
    cancel: &CancelToken,
) -> Result<Section<T>, SourceStatus> {
    match result {
        Err(status) if is_fatal(&status) => Err(status),
        _ if cancel.is_cancelled() => Err(SourceStatus::Cancelled),
        other => Ok(other),
    }
}

/// Loads pods, namespaces, deployments, services, recent events and secret names.
pub fn load_snapshot(
    env: &DevToolsEnv,
    target: &KubeTarget,
    now_ms: i64,
    cancel: &CancelToken,
) -> Result<KubeSnapshot, SourceStatus> {
    preflight(env)?;
    let pods = section(
        get_json(env, target, "pods", cancel).map(|j| parse_pods(&j, now_ms)),
        cancel,
    )?;
    let namespaces = section(
        get_json(env, target, "namespaces", cancel).map(|j| parse_namespaces(&j)),
        cancel,
    )?;
    let deployments = section(
        get_json(env, target, "deployments", cancel).map(|j| parse_deployments(&j, now_ms)),
        cancel,
    )?;
    let services = section(
        get_json(env, target, "services", cancel).map(|j| parse_services(&j, now_ms)),
        cancel,
    )?;
    let events = section(
        get_json(env, target, "events", cancel).map(|j| parse_events(&j, now_ms)),
        cancel,
    )?;
    let secrets = section(
        kubectl(env, &target.get_argv("secrets"), cancel)
            .map(|raw| parse_secret_names(&raw))
            .map_err(|f| kube_status(&f)),
        cancel,
    )?;
    Ok(KubeSnapshot {
        target: target.clone(),
        namespaces,
        pods,
        deployments,
        services,
        events,
        secrets,
    })
}

/// `kubectl describe`, with environment values and secret patterns masked.
pub fn load_describe(
    env: &DevToolsEnv,
    target: &KubeTarget,
    kind: DescribeKind,
    name: &str,
    cancel: &CancelToken,
) -> Result<String, SourceStatus> {
    if !is_kube_name(name) {
        return Err(SourceStatus::Failed(format!(
            "{name:?} is not a valid name"
        )));
    }
    preflight(env)?;
    let raw = kubectl(env, &target.describe_argv(kind.word(), name), cancel)
        .map_err(|f| kube_status(&f))?;
    Ok(redact_describe(&raw))
}

/// The last `tail` lines of a pod's log (at most [`MAX_TAIL`]), each line redacted.
pub fn load_pod_logs(
    env: &DevToolsEnv,
    target: &KubeTarget,
    pod: &str,
    container: Option<&str>,
    tail: u32,
    cancel: &CancelToken,
) -> Result<Vec<String>, SourceStatus> {
    if !is_kube_name(pod) {
        return Err(SourceStatus::Failed(format!(
            "{pod:?} is not a valid pod name"
        )));
    }
    preflight(env)?;
    let argv = target.logs_argv(pod, container, tail.clamp(1, MAX_TAIL));
    let raw = kubectl(env, &argv, cancel).map_err(|f| kube_status(&f))?;
    Ok(raw.lines().map(redact_line).collect())
}

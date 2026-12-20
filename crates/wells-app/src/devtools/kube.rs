//! `kubectl` argv builders and JSON parsers for the read-only cluster view. A selected context is
//! passed per call with `--context=`; kubeconfig is never changed.

use serde_json::Value;
use wells_core::provider_history::parse_rfc3339_ms;

use super::redact::redact_line;
use super::runner::KUBE_REQUEST_TIMEOUT_SECS;

pub const DEFAULT_NAMESPACE: &str = "default";
pub const MAX_ROWS: usize = 500;
pub const MAX_EVENTS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KubeTarget {
    pub context: Option<String>,
    pub namespace: String,
}

impl KubeTarget {
    #[must_use]
    pub fn new(context: Option<&str>, namespace: &str) -> Self {
        Self {
            context: context.map(str::to_owned),
            namespace: if namespace.trim().is_empty() {
                DEFAULT_NAMESPACE.to_owned()
            } else {
                namespace.to_owned()
            },
        }
    }

    fn base(&self) -> Vec<String> {
        let mut argv = Vec::new();
        if let Some(context) = &self.context {
            argv.push(format!("--context={context}"));
        }
        argv.push(format!("--request-timeout={KUBE_REQUEST_TIMEOUT_SECS}s"));
        argv
    }

    fn namespaced(&self, words: &[&str]) -> Vec<String> {
        let mut argv = self.base();
        argv.extend(words.iter().map(|w| (*w).to_owned()));
        argv.push(format!("--namespace={}", self.namespace));
        argv
    }

    #[must_use]
    pub fn get_argv(&self, resource: &str) -> Vec<String> {
        let mut argv = if resource == "namespaces" {
            let mut argv = self.base();
            argv.extend(["get".to_owned(), resource.to_owned()]);
            argv
        } else {
            self.namespaced(&["get", resource])
        };
        let output = if resource == "secrets" {
            "name"
        } else {
            "json"
        };
        argv.push(format!("--output={output}"));
        argv
    }

    #[must_use]
    pub fn describe_argv(&self, kind: &str, name: &str) -> Vec<String> {
        self.namespaced(&["describe", kind, name])
    }

    #[must_use]
    pub fn logs_argv(&self, pod: &str, container: Option<&str>, tail: u32) -> Vec<String> {
        let mut argv = self.namespaced(&["logs", pod]);
        argv.push(format!("--tail={tail}"));
        if let Some(container) = container {
            argv.push(format!("--container={container}"));
        }
        argv
    }
}

#[must_use]
pub fn contexts_argv() -> Vec<String> {
    ["config", "get-contexts", "--output=name"]
        .map(str::to_owned)
        .to_vec()
}

#[must_use]
pub fn current_context_argv() -> Vec<String> {
    ["config", "current-context"].map(str::to_owned).to_vec()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pod {
    pub name: String,
    pub ready: String,
    pub status: String,
    pub restarts: u64,
    pub age: String,
    pub containers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    pub name: String,
    pub ready: String,
    pub up_to_date: u64,
    pub available: u64,
    pub age: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub kind: String,
    pub cluster_ip: String,
    pub ports: String,
    pub age: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeEvent {
    pub kind: String,
    pub reason: String,
    pub object: String,
    pub message: String,
    pub count: u64,
    pub age: String,
    at_ms: i64,
}

fn items(json: &Value) -> impl Iterator<Item = &Value> {
    json.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ROWS)
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

fn number(value: &Value, pointer: &str) -> u64 {
    value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

fn name(item: &Value) -> String {
    text(item, "/metadata/name").to_owned()
}

fn timestamp(raw: &str) -> Option<i64> {
    parse_rfc3339_ms(raw).and_then(|ms| i64::try_from(ms).ok())
}

fn created_ms(item: &Value) -> Option<i64> {
    timestamp(text(item, "/metadata/creationTimestamp"))
}

/// `kubectl`-style age: `45s`, `12m`, `3h`, `9d`.
#[must_use]
pub fn format_age(now_ms: i64, then_ms: Option<i64>) -> String {
    let Some(then) = then_ms else {
        return "-".to_owned();
    };
    let secs = (now_ms - then).max(0) / 1000;
    match secs {
        s if s < 120 => format!("{s}s"),
        s if s < 2 * 3600 => format!("{}m", s / 60),
        s if s < 2 * 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub fn parse_json(raw: &str) -> Result<Value, String> {
    serde_json::from_str(raw).map_err(|err| format!("unexpected kubectl output: {err}"))
}

#[must_use]
pub fn parse_namespaces(json: &Value) -> Vec<String> {
    items(json).map(name).filter(|n| !n.is_empty()).collect()
}

fn container_reason(status: &Value) -> Option<&str> {
    ["/state/waiting/reason", "/state/terminated/reason"]
        .iter()
        .map(|p| text(status, p))
        .find(|r| !r.is_empty())
}

fn pod_status(item: &Value, statuses: &[Value]) -> String {
    if item.pointer("/metadata/deletionTimestamp").is_some() {
        return "Terminating".to_owned();
    }
    let reason = text(item, "/status/reason");
    if !reason.is_empty() {
        return reason.to_owned();
    }
    statuses
        .iter()
        .filter(|s| s.get("ready").and_then(Value::as_bool) != Some(true))
        .find_map(container_reason)
        .unwrap_or_else(|| text(item, "/status/phase"))
        .to_owned()
}

#[must_use]
pub fn parse_pods(json: &Value, now_ms: i64) -> Vec<Pod> {
    items(json)
        .map(|item| {
            let statuses = item
                .pointer("/status/containerStatuses")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let containers: Vec<String> = item
                .pointer("/spec/containers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|c| text(c, "/name").to_owned())
                .collect();
            let ready = statuses
                .iter()
                .filter(|s| s.get("ready").and_then(Value::as_bool) == Some(true))
                .count();
            Pod {
                name: name(item),
                ready: format!("{ready}/{}", containers.len().max(statuses.len())),
                status: pod_status(item, &statuses),
                restarts: statuses.iter().map(|s| number(s, "/restartCount")).sum(),
                age: format_age(now_ms, created_ms(item)),
                containers,
            }
        })
        .collect()
}

#[must_use]
pub fn parse_deployments(json: &Value, now_ms: i64) -> Vec<Deployment> {
    items(json)
        .map(|item| Deployment {
            name: name(item),
            ready: format!(
                "{}/{}",
                number(item, "/status/readyReplicas"),
                number(item, "/spec/replicas")
            ),
            up_to_date: number(item, "/status/updatedReplicas"),
            available: number(item, "/status/availableReplicas"),
            age: format_age(now_ms, created_ms(item)),
        })
        .collect()
}

fn service_ports(item: &Value) -> String {
    let ports: Vec<String> = item
        .pointer("/spec/ports")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| {
            let node = number(p, "/nodePort");
            let proto = text(p, "/protocol");
            let proto = if proto.is_empty() { "TCP" } else { proto };
            match node {
                0 => format!("{}/{proto}", number(p, "/port")),
                node => format!("{}:{node}/{proto}", number(p, "/port")),
            }
        })
        .collect();
    if ports.is_empty() {
        "<none>".to_owned()
    } else {
        ports.join(",")
    }
}

#[must_use]
pub fn parse_services(json: &Value, now_ms: i64) -> Vec<Service> {
    items(json)
        .map(|item| Service {
            name: name(item),
            kind: text(item, "/spec/type").to_owned(),
            cluster_ip: text(item, "/spec/clusterIP").to_owned(),
            ports: service_ports(item),
            age: format_age(now_ms, created_ms(item)),
        })
        .collect()
}

fn event_time(item: &Value) -> Option<i64> {
    [
        "/lastTimestamp",
        "/eventTime",
        "/series/lastObservedTime",
        "/metadata/creationTimestamp",
    ]
    .iter()
    .find_map(|p| timestamp(text(item, p)))
}

#[must_use]
pub fn parse_events(json: &Value, now_ms: i64) -> Vec<KubeEvent> {
    let mut events: Vec<KubeEvent> = items(json)
        .map(|item| {
            let at = event_time(item);
            KubeEvent {
                kind: text(item, "/type").to_owned(),
                reason: text(item, "/reason").to_owned(),
                object: format!(
                    "{}/{}",
                    text(item, "/involvedObject/kind"),
                    text(item, "/involvedObject/name")
                ),
                message: redact_line(text(item, "/message").trim()),
                count: number(item, "/count").max(1),
                age: format_age(now_ms, at),
                at_ms: at.unwrap_or(0),
            }
        })
        .collect();
    events.sort_by_key(|e| std::cmp::Reverse(e.at_ms));
    events.truncate(MAX_EVENTS);
    events
}

/// `kubectl get secrets --output=name` lines (`secret/name`) to bare names; values never load.
#[must_use]
pub fn parse_secret_names(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.rsplit('/').next().unwrap_or(l).to_owned())
        .take(MAX_ROWS)
        .collect()
}

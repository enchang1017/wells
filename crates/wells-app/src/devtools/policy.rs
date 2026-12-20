//! Read-only argv allowlist (ADR-0044). Every command the Dev Tools panel runs is checked here
//! first; anything that could change a cluster, a container, kubeconfig or a process is refused.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tool {
    Kubectl,
    Docker,
    Lsof,
    Ps,
    Sysctl,
    VmStat,
    Df,
}

pub const LSOF_ARGS: [&str; 3] = ["-nP", "-iTCP", "-sTCP:LISTEN"];
pub const PS_ARGS: [&str; 2] = ["-axo", "pid=,ppid=,pcpu=,rss=,comm="];
pub const SYSCTL_ARGS: [&str; 3] = ["-n", "hw.ncpu", "hw.memsize"];
pub const DF_ARGS: [&str; 2] = ["-k", "/"];
pub const DOCKER_PS_FORMAT: &str = "--format={{json .}}";
pub const MAX_TAIL: u32 = 5000;

const KUBE_GET: [&str; 6] = [
    "namespaces",
    "pods",
    "deployments",
    "services",
    "events",
    "secrets",
];
const KUBE_DESCRIBE: [&str; 3] = ["pod", "deployment", "service"];
const KUBE_FLAGS: [&str; 6] = [
    "context",
    "namespace",
    "request-timeout",
    "output",
    "tail",
    "container",
];

impl Tool {
    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Kubectl => "kubectl",
            Self::Docker => "docker",
            Self::Lsof => "lsof",
            Self::Ps => "ps",
            Self::Sysctl => "sysctl",
            Self::VmStat => "vm_stat",
            Self::Df => "df",
        }
    }
}

/// Refuses any argv that is not one of the read-only shapes Wells builds.
pub fn check_argv(tool: Tool, argv: &[String]) -> Result<(), String> {
    if let Some(bad) = argv
        .iter()
        .find(|a| a.is_empty() || a.chars().any(char::is_control))
    {
        return Err(format!("argument {bad:?} is not allowed"));
    }
    match tool {
        Tool::Kubectl => check_kubectl(argv),
        Tool::Docker => check_docker(argv),
        Tool::Lsof => exact(tool, argv, &LSOF_ARGS),
        Tool::Ps => exact(tool, argv, &PS_ARGS),
        Tool::Sysctl => exact(tool, argv, &SYSCTL_ARGS),
        Tool::VmStat => exact(tool, argv, &[]),
        Tool::Df => exact(tool, argv, &DF_ARGS),
    }
}

fn exact(tool: Tool, argv: &[String], allowed: &[&str]) -> Result<(), String> {
    if argv.iter().map(String::as_str).eq(allowed.iter().copied()) {
        Ok(())
    } else {
        Err(format!(
            "{} {} is not an allowed read-only command",
            tool.binary(),
            argv.join(" ")
        ))
    }
}

/// A valid Kubernetes object name or namespace: lowercase RFC 1123 subdomain characters.
#[must_use]
pub fn is_kube_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// Context names come from the user's kubeconfig; only refuse what could be read as a flag.
#[must_use]
pub fn is_context_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.starts_with('-')
        && name.len() <= 256
        && !name.chars().any(char::is_control)
}

#[must_use]
pub fn is_container_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with(['-', '.'])
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

struct Split<'a> {
    words: Vec<&'a str>,
    flags: Vec<(&'a str, &'a str)>,
}

fn split<'a>(argv: &'a [String], known: &[&str]) -> Result<Split<'a>, String> {
    let mut words = Vec::new();
    let mut flags = Vec::new();
    for arg in argv {
        if let Some(flag) = arg.strip_prefix("--") {
            let (name, value) = flag
                .split_once('=')
                .ok_or_else(|| format!("flag {arg} must be written as --name=value"))?;
            if !known.contains(&name) || flags.iter().any(|(n, _)| *n == name) {
                return Err(format!("flag --{name} is not allowed"));
            }
            flags.push((name, value));
        } else if arg.starts_with('-') {
            return Err(format!("flag {arg} is not allowed"));
        } else {
            words.push(arg.as_str());
        }
    }
    Ok(Split { words, flags })
}

impl Split<'_> {
    fn flag(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }

    fn only(&self, allowed: &[&str]) -> Result<(), String> {
        match self.flags.iter().find(|(n, _)| !allowed.contains(n)) {
            Some((name, _)) => Err(format!("flag --{name} is not allowed here")),
            None => Ok(()),
        }
    }
}

fn check_common_kube_flags(split: &Split<'_>) -> Result<(), String> {
    if let Some(context) = split.flag("context")
        && !is_context_name(context)
    {
        return Err(format!("context {context:?} is not allowed"));
    }
    if let Some(ns) = split.flag("namespace")
        && !is_kube_name(ns)
    {
        return Err(format!("namespace {ns:?} is not a valid name"));
    }
    if let Some(timeout) = split.flag("request-timeout") {
        let secs = timeout
            .strip_suffix('s')
            .and_then(|n| n.parse::<u32>().ok());
        if !secs.is_some_and(|s| (1..=120).contains(&s)) {
            return Err(format!("request timeout {timeout:?} is not allowed"));
        }
    }
    Ok(())
}

fn check_tail(value: Option<&str>) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some(raw)
            if raw
                .parse::<u32>()
                .is_ok_and(|n| (1..=MAX_TAIL).contains(&n)) =>
        {
            Ok(())
        }
        Some(raw) => Err(format!("tail {raw:?} is not allowed")),
    }
}

fn check_kubectl(argv: &[String]) -> Result<(), String> {
    let split = split(argv, &KUBE_FLAGS)?;
    check_common_kube_flags(&split)?;
    match split.words.as_slice() {
        ["config", "get-contexts"] => {
            split.only(&["output"])?;
            match split.flag("output") {
                Some("name") => Ok(()),
                _ => Err("config get-contexts must use --output=name".to_owned()),
            }
        }
        ["config", "current-context"] => split.only(&[]),
        ["get", resource] if KUBE_GET.contains(resource) => check_kube_get(&split, resource),
        ["describe", kind, name] if KUBE_DESCRIBE.contains(kind) && is_kube_name(name) => {
            split.only(&["context", "namespace", "request-timeout"])
        }
        ["logs", pod] if is_kube_name(pod) => {
            split.only(&[
                "context",
                "namespace",
                "request-timeout",
                "tail",
                "container",
            ])?;
            check_tail(split.flag("tail"))?;
            match split.flag("container") {
                Some(c) if !is_kube_name(c) => Err(format!("container {c:?} is not valid")),
                _ => Ok(()),
            }
        }
        words => Err(format!(
            "kubectl {} is not an allowed read-only command",
            words.join(" ")
        )),
    }
}

fn check_kube_get(split: &Split<'_>, resource: &str) -> Result<(), String> {
    split.only(&["context", "namespace", "request-timeout", "output"])?;
    let wanted = if resource == "secrets" {
        "name"
    } else {
        "json"
    };
    if split.flag("output") != Some(wanted) {
        return Err(format!("get {resource} must use --output={wanted}"));
    }
    if resource == "namespaces" && split.flag("namespace").is_some() {
        return Err("get namespaces takes no --namespace".to_owned());
    }
    Ok(())
}

fn check_docker(argv: &[String]) -> Result<(), String> {
    let split = split(argv, &["format", "tail"])?;
    match split.words.as_slice() {
        ["ps"] => {
            split.only(&["format"])?;
            if argv.iter().any(|a| a == DOCKER_PS_FORMAT) {
                Ok(())
            } else {
                Err(format!("docker ps must use {DOCKER_PS_FORMAT}"))
            }
        }
        ["logs", id] if is_container_id(id) => {
            split.only(&["tail"])?;
            check_tail(split.flag("tail"))
        }
        ["inspect", id] if is_container_id(id) => split.only(&[]),
        words => Err(format!(
            "docker {} is not an allowed read-only command",
            words.join(" ")
        )),
    }
}

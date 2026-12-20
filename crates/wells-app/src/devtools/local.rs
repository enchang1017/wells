//! Local services: TCP ports in LISTEN state (`lsof`) and Docker containers (`docker ps`), plus
//! read-only container logs and inspect output. Nothing here stops or changes a process.

use serde_json::Value;

use super::SourceStatus;
use super::policy::{DOCKER_PS_FORMAT, LSOF_ARGS, MAX_TAIL, Tool, is_container_id};
use super::redact::{redact_inspect, redact_line};
use super::runner::{DevToolsEnv, ToolFailure, docker_status, local_status, run_tool};
use crate::review::CancelToken;

pub const MAX_PORTS: usize = 500;
pub const MAX_CONTAINERS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    pub pid: u32,
    pub command: String,
    pub addresses: Vec<String>,
}

impl ListeningPort {
    /// Whether a browser on this Mac can reach it as `http://localhost:<port>`.
    #[must_use]
    pub fn local_http(&self) -> bool {
        self.addresses.iter().any(|a| {
            matches!(
                a.as_str(),
                "*" | "127.0.0.1" | "[::1]" | "localhost" | "0.0.0.0" | "[::]"
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub ports: String,
}

#[must_use]
pub fn localhost_url(port: u16) -> String {
    format!("http://localhost:{port}")
}

fn unescape_lsof(command: &str) -> String {
    command.replace("\\x20", " ")
}

fn split_endpoint(name: &str) -> Option<(String, u16)> {
    let (address, port) = name.rsplit_once(':')?;
    Some((address.to_owned(), port.parse().ok()?))
}

/// Parses `lsof -nP -iTCP -sTCP:LISTEN`; one row per (pid, port), sorted by port.
#[must_use]
pub fn parse_lsof(raw: &str) -> Vec<ListeningPort> {
    let mut rows: Vec<ListeningPort> = Vec::new();
    for line in raw.lines().skip_while(|l| l.starts_with("COMMAND")) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let (Some(command), Some(pid), Some(name)) = (cols.first(), cols.get(1), cols.get(8))
        else {
            continue;
        };
        let (Ok(pid), Some((address, port))) = (pid.parse::<u32>(), split_endpoint(name)) else {
            continue;
        };
        match rows.iter_mut().find(|r| r.pid == pid && r.port == port) {
            Some(row) if !row.addresses.contains(&address) => row.addresses.push(address),
            Some(_) => {}
            None => rows.push(ListeningPort {
                port,
                pid,
                command: unescape_lsof(command),
                addresses: vec![address],
            }),
        }
    }
    rows.sort_by_key(|r| (r.port, r.pid));
    rows.truncate(MAX_PORTS);
    rows
}

/// Parses `docker ps --format={{json .}}`, one JSON object per line.
#[must_use]
pub fn parse_docker_ps(raw: &str) -> Vec<Container> {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|row| {
            let field = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            Container {
                id: field("ID"),
                name: field("Names"),
                image: field("Image"),
                status: field("Status"),
                ports: field("Ports"),
            }
        })
        .filter(|c| is_container_id(&c.id))
        .take(MAX_CONTAINERS)
        .collect()
}

pub fn load_ports(
    env: &DevToolsEnv,
    cancel: &CancelToken,
) -> Result<Vec<ListeningPort>, SourceStatus> {
    let argv: Vec<String> = LSOF_ARGS.map(str::to_owned).to_vec();
    match run_tool(env, Tool::Lsof, &argv, cancel) {
        Ok(out) => Ok(parse_lsof(&out.stdout)),
        Err(ToolFailure::Exited {
            code: Some(1),
            stderr,
        }) if stderr.trim().is_empty() => Ok(Vec::new()),
        Err(failure) => Err(local_status(&failure, "lsof")),
    }
}

pub fn load_containers(
    env: &DevToolsEnv,
    cancel: &CancelToken,
) -> Result<Vec<Container>, SourceStatus> {
    let argv = vec!["ps".to_owned(), DOCKER_PS_FORMAT.to_owned()];
    run_tool(env, Tool::Docker, &argv, cancel)
        .map(|out| parse_docker_ps(&out.stdout))
        .map_err(|f| docker_status(&f))
}

fn checked_id(id: &str) -> Result<(), SourceStatus> {
    if is_container_id(id) {
        Ok(())
    } else {
        Err(SourceStatus::Failed(format!(
            "{id:?} is not a container id"
        )))
    }
}

/// `docker logs --tail=N` (stdout and stderr), each line redacted.
pub fn load_container_logs(
    env: &DevToolsEnv,
    id: &str,
    tail: u32,
    cancel: &CancelToken,
) -> Result<Vec<String>, SourceStatus> {
    checked_id(id)?;
    let argv = vec![
        "logs".to_owned(),
        format!("--tail={}", tail.clamp(1, MAX_TAIL)),
        id.to_owned(),
    ];
    let out = run_tool(env, Tool::Docker, &argv, cancel).map_err(|f| docker_status(&f))?;
    Ok(out
        .stdout
        .lines()
        .chain(out.stderr.lines())
        .map(redact_line)
        .collect())
}

/// `docker inspect` with `Config.Env` values masked.
pub fn load_container_inspect(
    env: &DevToolsEnv,
    id: &str,
    cancel: &CancelToken,
) -> Result<String, SourceStatus> {
    checked_id(id)?;
    let argv = vec!["inspect".to_owned(), id.to_owned()];
    let out = run_tool(env, Tool::Docker, &argv, cancel).map_err(|f| docker_status(&f))?;
    Ok(redact_inspect(&out.stdout))
}

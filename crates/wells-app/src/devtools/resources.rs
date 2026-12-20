//! Machine CPU, memory and disk, and the process tree under each Wells session's pid, from one
//! `ps` table plus `sysctl`, `vm_stat` and `df`. Read-only.

use std::collections::BTreeMap;

use super::SourceStatus;
use super::policy::{DF_ARGS, PS_ARGS, SYSCTL_ARGS, Tool};
use super::runner::{DevToolsEnv, local_status, run_tool};
use crate::review::CancelToken;

pub const MAX_TREE_NODES: usize = 100;
pub const MAX_TREE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct ProcRow {
    pub pid: u32,
    pub ppid: u32,
    pub cpu: f32,
    pub rss_kb: u64,
    pub command: String,
}

impl ProcRow {
    #[must_use]
    pub fn short_command(&self) -> &str {
        self.command.rsplit('/').next().unwrap_or(&self.command)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MachineStats {
    pub cpus: Option<u32>,
    pub cpu_percent: Option<f32>,
    pub mem_total: Option<u64>,
    pub mem_used: Option<u64>,
    pub disk_total: Option<u64>,
    pub disk_used: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionTree {
    pub label: String,
    pub session_id: String,
    pub pid: u32,
    pub processes: Vec<(usize, ProcRow)>,
}

impl SessionTree {
    #[must_use]
    pub fn total_cpu(&self) -> f32 {
        self.processes.iter().map(|(_, p)| p.cpu).sum()
    }

    #[must_use]
    pub fn total_rss_kb(&self) -> u64 {
        self.processes.iter().map(|(_, p)| p.rss_kb).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResourceSnapshot {
    pub machine: MachineStats,
    pub sessions: Vec<SessionTree>,
    pub ps_error: Option<SourceStatus>,
}

/// A Wells session with a live process: label, session id and pid (the daemon's record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRoot {
    pub label: String,
    pub session_id: String,
    pub pid: u32,
}

#[must_use]
pub fn parse_ps(raw: &str) -> Vec<ProcRow> {
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let ppid = parts.next()?.parse().ok()?;
            let cpu = parts.next()?.replace(',', ".").parse().ok()?;
            let rss_kb = parts.next()?.parse().ok()?;
            let command = parts.collect::<Vec<_>>().join(" ");
            Some(ProcRow {
                pid,
                ppid,
                cpu,
                rss_kb,
                command,
            })
        })
        .collect()
}

/// The process at `root` and its descendants, depth first, capped in size and depth.
#[must_use]
pub fn process_tree(rows: &[ProcRow], root: u32) -> Vec<(usize, ProcRow)> {
    let mut children: BTreeMap<u32, Vec<&ProcRow>> = BTreeMap::new();
    for row in rows.iter().filter(|r| r.pid != r.ppid) {
        children.entry(row.ppid).or_default().push(row);
    }
    let Some(start) = rows.iter().find(|r| r.pid == root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![(0_usize, start)];
    while let Some((depth, row)) = stack.pop() {
        if out.len() >= MAX_TREE_NODES {
            break;
        }
        out.push((depth, row.clone()));
        if depth + 1 > MAX_TREE_DEPTH {
            continue;
        }
        if let Some(kids) = children.get(&row.pid) {
            stack.extend(kids.iter().rev().map(|kid| (depth + 1, *kid)));
        }
    }
    out
}

#[must_use]
pub fn parse_sysctl(raw: &str) -> (Option<u32>, Option<u64>) {
    let mut lines = raw.lines().map(str::trim);
    let cpus = lines.next().and_then(|l| l.parse().ok());
    let mem = lines.next().and_then(|l| l.parse().ok());
    (cpus, mem)
}

fn vm_value(raw: &str, label: &str) -> Option<u64> {
    raw.lines()
        .find(|l| l.trim_start().starts_with(label))
        .and_then(|l| l.rsplit(':').next())
        .and_then(|v| v.trim().trim_end_matches('.').parse().ok())
}

/// Used memory from `vm_stat`: active + wired + compressed pages, in bytes.
#[must_use]
pub fn parse_vm_stat(raw: &str) -> Option<u64> {
    let page = raw
        .lines()
        .next()?
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    let pages = vm_value(raw, "Pages active")?
        + vm_value(raw, "Pages wired down")?
        + vm_value(raw, "Pages occupied by compressor").unwrap_or(0);
    Some(pages * page)
}

/// Total and used bytes of `/` from `df -k /` (used = total − available).
#[must_use]
pub fn parse_df(raw: &str) -> Option<(u64, u64)> {
    let line = raw.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    let total = cols.get(1)?.parse::<u64>().ok()? * 1024;
    let avail = cols.get(3)?.parse::<u64>().ok()? * 1024;
    Some((total, total.saturating_sub(avail)))
}

fn run_fixed(env: &DevToolsEnv, tool: Tool, args: &[&str], cancel: &CancelToken) -> Option<String> {
    let argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    run_tool(env, tool, &argv, cancel)
        .ok()
        .map(|out| out.stdout)
}

fn machine_stats(env: &DevToolsEnv, rows: &[ProcRow], cancel: &CancelToken) -> MachineStats {
    let (cpus, mem_total) = run_fixed(env, Tool::Sysctl, &SYSCTL_ARGS, cancel)
        .map_or((None, None), |raw| parse_sysctl(&raw));
    let mem_used = run_fixed(env, Tool::VmStat, &[], cancel).and_then(|raw| parse_vm_stat(&raw));
    let disk = run_fixed(env, Tool::Df, &DF_ARGS, cancel).and_then(|raw| parse_df(&raw));
    #[allow(clippy::cast_precision_loss)]
    let cpu_percent = cpus
        .filter(|n| *n > 0 && !rows.is_empty())
        .map(|n| rows.iter().map(|r| r.cpu).sum::<f32>() / n as f32);
    MachineStats {
        cpus,
        cpu_percent,
        mem_total,
        mem_used,
        disk_total: disk.map(|d| d.0),
        disk_used: disk.map(|d| d.1),
    }
}

/// One `ps` table for every tree, then the machine totals. Blocking.
pub fn load_resources(
    env: &DevToolsEnv,
    roots: &[SessionRoot],
    cancel: &CancelToken,
) -> ResourceSnapshot {
    let argv: Vec<String> = PS_ARGS.map(str::to_owned).to_vec();
    let (rows, ps_error) = match run_tool(env, Tool::Ps, &argv, cancel) {
        Ok(out) => (parse_ps(&out.stdout), None),
        Err(failure) => (Vec::new(), Some(local_status(&failure, "ps"))),
    };
    let sessions = roots
        .iter()
        .map(|root| SessionTree {
            label: root.label.clone(),
            session_id: root.session_id.clone(),
            pid: root.pid,
            processes: process_tree(&rows, root.pid),
        })
        .collect();
    ResourceSnapshot {
        machine: machine_stats(env, &rows, cancel),
        sessions,
        ps_error,
    }
}

/// `1.5 GiB`, `320 MiB`, `12 KiB`.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 || unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

//! CLI handlers for `wells machine` (add / ls / rm / connect), federated `wells ls`,
//! and `machine:session` routing (F14).

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Subcommand;
use serde_json::json;
use tokio::signal::unix::{SignalKind, signal};
use wells_core::{
    AgentRegistry, DEFAULT_TUNNEL_ENSURE_TIMEOUT, FederatedSession, MachineConfig, MachineHealth,
    MachineRegistry, MachineStatus, MachineTunnelHandle, PidStatus, ResolvedMachineTarget,
    RuntimePaths, SshForwardSpec, default_local_socket_for_alias, ensure_machine_tunnel,
    ensure_running, inspect_pid_file, labels_match_filters, list_federated_sessions,
    machines_registry_path, parse_label_filter, probe_machine_status, remove_pid_file_if_matches,
    resolve_socket_for_target, stop_machine_tunnel, tunnel_backoff_from_env,
    tunnel_connect_timeout_from_env, tunnel_health_interval_from_env, tunnel_pid_path,
    validate_local_socket_not_reserved, write_pid_file,
};
use wells_protocol::{ProcessState, SessionMeta, TeamRole};

#[derive(Debug, Subcommand)]
pub enum MachineCommand {
    /// Register a remote machine over SSH Unix socket forwarding (`ssh -N -L`).
    Add {
        /// SSH target (`<user@host>` or `<host>`).
        host: String,

        /// Short alias for this machine (defaults to hostname prefix; `local` is reserved).
        #[arg(long, value_name = "ALIAS")]
        name: Option<String>,

        /// Optional SSH port override (`-p <PORT>`).
        #[arg(long, value_name = "PORT")]
        port: Option<u16>,

        /// Unix Domain Socket path on the remote host (default: /tmp/wells/daemon.sock).
        #[arg(long, value_name = "PATH")]
        remote_socket: Option<String>,

        /// Local forwarded Unix Domain Socket path (default: <socket_dir>/m-<alias>.sock).
        #[arg(long, value_name = "PATH")]
        local_socket: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// List registered remote machines and their live health status.
    Ls {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Remove a registered remote machine by alias.
    Rm {
        /// Machine alias to remove.
        alias: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Run an SSH Unix socket forwarding tunnel supervisor with automatic reconnect.
    Connect {
        /// Machine alias to connect.
        alias: String,

        /// Internal flag used when transparently spawning a detached background tunnel supervisor.
        #[arg(long, hide = true)]
        daemonized: bool,
    },
}

pub fn run_machine_command(socket_override: Option<PathBuf>, action: MachineCommand) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(handle_machine_command(paths, action))
}

async fn handle_machine_command(paths: RuntimePaths, action: MachineCommand) -> ExitCode {
    match action {
        MachineCommand::Add {
            host,
            name,
            port,
            remote_socket,
            local_socket,
            json: as_json,
        } => handle_machine_add(
            paths,
            host,
            name,
            port,
            remote_socket,
            local_socket,
            as_json,
        ),
        MachineCommand::Ls { json: as_json } => handle_machine_ls(paths, as_json).await,
        MachineCommand::Rm {
            alias,
            json: as_json,
        } => handle_machine_rm(paths, alias, as_json).await,
        MachineCommand::Connect { alias, daemonized } => {
            handle_machine_connect(paths, alias, daemonized).await
        }
    }
}

fn handle_machine_add(
    paths: RuntimePaths,
    host: String,
    name: Option<String>,
    port: Option<u16>,
    remote_socket: Option<String>,
    local_socket: Option<PathBuf>,
    as_json: bool,
) -> ExitCode {
    let reg_path = machines_registry_path(&paths);
    let mut registry = match MachineRegistry::load(&reg_path) {
        Ok(reg) => reg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let candidate_alias = match name.as_deref() {
        Some(explicit) => match wells_core::validate_machine_alias(explicit) {
            Ok(a) => a,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
        None => match wells_core::derive_default_alias(&host) {
            Ok(a) => a,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
    };

    let resolved_local_socket = match local_socket {
        Some(explicit) => explicit,
        None => match default_local_socket_for_alias(&paths, &candidate_alias) {
            Ok(sock) => sock,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
    };

    let config = match MachineConfig::new(
        &host,
        Some(&candidate_alias),
        port,
        remote_socket.as_deref(),
        resolved_local_socket,
    ) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let ssh_spec = match SshForwardSpec::from_machine(&config) {
        Ok(spec) => spec,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = registry.add_for_runtime(config.clone(), &paths) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    if let Err(err) = registry.save_atomic(&reg_path) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    if as_json {
        let payload = json!({
            "machine": config,
            "ssh_command": {
                "program": ssh_spec.program,
                "args": ssh_spec.args,
            },
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("machine add JSON serialization")
        );
    } else {
        println!(
            "added machine {} ({}) -> {}",
            config.alias,
            config.host,
            config.local_socket.display()
        );
    }
    ExitCode::SUCCESS
}

async fn handle_machine_ls(paths: RuntimePaths, as_json: bool) -> ExitCode {
    let reg_path = machines_registry_path(&paths);
    let registry = match MachineRegistry::load(&reg_path) {
        Ok(reg) => reg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut statuses = Vec::new();
    for config in registry.list() {
        statuses.push(probe_machine_status(&config).await);
    }

    if as_json {
        let payload = json!({ "machines": statuses });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("machine ls JSON serialization")
        );
    } else if statuses.is_empty() {
        println!("No remote machines registered.");
    } else {
        print!("{}", format_machines_table(&statuses));
    }
    ExitCode::SUCCESS
}

async fn handle_machine_rm(paths: RuntimePaths, alias: String, as_json: bool) -> ExitCode {
    let reg_path = machines_registry_path(&paths);
    let mut registry = match MachineRegistry::load(&reg_path) {
        Ok(reg) => reg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let removed = match registry.remove(&alias) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = registry.save_atomic(&reg_path) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    if let Err(err) = stop_machine_tunnel(&paths, &removed.alias, Duration::from_secs(3)).await {
        eprintln!(
            "warning: failed to stop background tunnel for {}: {err}",
            removed.alias
        );
    }

    if as_json {
        let payload = json!({ "removed": removed });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("machine rm JSON serialization")
        );
    } else {
        println!("removed machine {} ({})", removed.alias, removed.host);
    }
    ExitCode::SUCCESS
}

async fn handle_machine_connect(paths: RuntimePaths, alias: String, daemonized: bool) -> ExitCode {
    if daemonized {
        // SAFETY: Setting `SIGHUP` to `SIG_IGN` is async-signal-safe and ensures detached
        // tunnel supervisors survive controlling-terminal closure on macOS.
        unsafe {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
        }
    }

    let reg_path = machines_registry_path(&paths);
    let registry = match MachineRegistry::load(&reg_path) {
        Ok(reg) => reg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let Some(config) = registry.get(&alias).cloned() else {
        eprintln!("error: machine {alias:?} not found (register it with `wells machine add`)");
        return ExitCode::FAILURE;
    };

    if let Err(err) = validate_local_socket_not_reserved(&config.local_socket, &paths) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    let pid_path = tunnel_pid_path(&paths, &config.alias);
    if let Some(parent) = pid_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!("error: failed to create tunnel state directory: {err}");
        return ExitCode::FAILURE;
    }

    let my_pid = std::process::id();
    if matches!(inspect_pid_file(&pid_path), Ok(PidStatus::Alive(existing)) if existing != my_pid) {
        return ExitCode::SUCCESS;
    }

    let handle = match MachineTunnelHandle::spawn_ssh_tunnel_guarded(
        config.clone(),
        Some(paths.socket_path.clone()),
        tunnel_backoff_from_env(),
        tunnel_health_interval_from_env(),
    ) {
        Ok(h) => h,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = write_pid_file(&pid_path, my_pid) {
        eprintln!("error: failed to write tunnel PID file: {err}");
        handle.shutdown().await;
        return ExitCode::FAILURE;
    }

    if !daemonized {
        println!(
            "forwarding {} ({}) -> {}",
            config.alias,
            config.host,
            config.local_socket.display()
        );
    }

    let mut health_rx = handle.subscribe_health();
    let mut sigterm = signal(SignalKind::terminate()).ok();
    let mut failed_reason: Option<String> = None;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => break,
            changed = health_rx.changed() => {
                if changed.is_err() {
                    if let MachineHealth::Offline { reason } = health_rx.borrow().clone() {
                        failed_reason = Some(reason);
                    }
                    break;
                }
                if !daemonized {
                    let state = health_rx.borrow().clone();
                    println!("[{}] {}", config.alias, state.label());
                }
            }
        }
    }

    handle.shutdown().await;
    let _ = remove_pid_file_if_matches(&pid_path, my_pid);
    if let Some(reason) = failed_reason {
        eprintln!("error: {reason}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Runs a client command targeting `<session>`, `local:<session>`, or `<machine>:<session>`.
///
/// Auto-starts the local daemon when targeting `local` (if `autostart` is enabled), and
/// transparently ensures an SSH forwarding tunnel (`ssh -N -L`) when targeting a registered
/// remote machine whose local forwarded socket is not yet active.
pub fn run_routed_client_command<F, Fut>(
    socket_override: Option<PathBuf>,
    autostart: bool,
    raw_target: String,
    handler: F,
) -> ExitCode
where
    F: FnOnce(ResolvedMachineTarget) -> Fut,
    Fut: std::future::Future<Output = ExitCode>,
{
    let local_paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let resolved = match resolve_socket_for_target(&local_paths, &raw_target) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(async move {
        let exe_path = match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                eprintln!("error: failed to locate current `wells` executable: {err}");
                return ExitCode::FAILURE;
            }
        };

        if resolved.is_remote {
            if let Some(ref machine_config) = resolved.machine_config {
                let timeout = tunnel_connect_timeout_from_env(DEFAULT_TUNNEL_ENSURE_TIMEOUT);
                if let Err(err) =
                    ensure_machine_tunnel(&exe_path, &local_paths, machine_config, timeout).await
                {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            }
        } else if let Err(err) = ensure_running(
            &exe_path,
            &local_paths,
            socket_override.as_deref(),
            autostart,
        )
        .await
        {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }

        handler(resolved).await
    })
}

/// Federated `wells ls` handler listing local + registered remote machine sessions.
pub async fn handle_federated_ls(
    paths: RuntimePaths,
    running_only: bool,
    label_filters: Vec<String>,
    as_json: bool,
) -> ExitCode {
    let mut parsed_filters = Vec::with_capacity(label_filters.len());
    for raw in &label_filters {
        match parse_label_filter(raw) {
            Ok(filter) => parsed_filters.push(filter),
            Err(err) => {
                eprintln!("error: invalid --label filter {raw:?}: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut list = match list_federated_sessions(&paths, !running_only).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if !parsed_filters.is_empty() {
        list.sessions
            .retain(|item| labels_match_filters(&item.session.labels, &parsed_filters));
    }

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&list).expect("federated ls JSON serialization")
        );
    } else {
        if list.sessions.is_empty() {
            println!("No sessions.");
        } else {
            print!("{}", format_federated_sessions_table(&list.sessions));
        }
        for warn in &list.warnings {
            eprintln!(
                "warning: machine {} unavailable: {}",
                warn.machine, warn.error
            );
        }
    }
    ExitCode::SUCCESS
}

fn format_process_column(process: &ProcessState) -> String {
    match process {
        ProcessState::Starting => "starting".to_owned(),
        ProcessState::Running { .. } => "running".to_owned(),
        ProcessState::Exited {
            exit_code: Some(code),
            ..
        } => format!("exited({code})"),
        ProcessState::Exited {
            signal: Some(sig), ..
        } => format!("signal({sig})"),
        ProcessState::Exited { .. } => "exited".to_owned(),
    }
}

fn format_agent_column(meta: &SessionMeta, registry: &AgentRegistry) -> String {
    let Some(ref kind) = meta.agent_kind else {
        return "-".to_owned();
    };
    match registry.get(kind) {
        Some(adapter) => format!("{} {}", adapter.icon_glyph, kind.as_str()),
        None => kind.to_string(),
    }
}

fn format_role_team_column(meta: &SessionMeta) -> String {
    let team = meta.team_name.as_deref().or(meta.team_id.as_deref());
    match (meta.role, team) {
        (TeamRole::Lead, Some(t)) => format!("LEAD:{t}"),
        (TeamRole::Lead, None) => "LEAD".to_owned(),
        (TeamRole::Worker, Some(t)) => format!("WORKER:{t}"),
        (TeamRole::Worker, None) => "WORKER".to_owned(),
        (TeamRole::Solo, Some(t)) => t.to_owned(),
        (TeamRole::Solo, None) => "-".to_owned(),
    }
}

fn pad_cell(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_owned()
    } else {
        let mut s = String::with_capacity(text.len() + (width - len));
        s.push_str(text);
        for _ in 0..(width - len) {
            s.push(' ');
        }
        s
    }
}

/// Formats federated sessions with `MACHINE`, `ADDR`, `AGENT`, and `ROLE` columns.
pub fn format_federated_sessions_table(sessions: &[FederatedSession]) -> String {
    let registry = AgentRegistry::load_default();
    let headers = [
        "MACHINE", "ADDR", "ID", "AGENT", "NAME", "ROLE", "STATE", "APP", "PID", "PROCESS",
        "COMMAND",
    ];
    let mut rows: Vec<[String; 11]> = Vec::with_capacity(sessions.len());
    let mut widths = headers.map(|h| h.chars().count());

    for item in sessions {
        let s = &item.session;
        let row = [
            item.machine.clone(),
            s.address.clone().unwrap_or_else(|| "-".to_owned()),
            s.id.to_string(),
            format_agent_column(&s.meta, &registry),
            s.name.clone().unwrap_or_else(|| "-".to_owned()),
            format_role_team_column(&s.meta),
            s.status.state.to_string(),
            s.status.app.clone().unwrap_or_else(|| "-".to_owned()),
            s.process
                .pid()
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            format_process_column(&s.process),
            s.command.join(" "),
        ];
        for (i, cell) in row.iter().enumerate() {
            let cell_w = cell.chars().count();
            if cell_w > widths[i] {
                widths[i] = cell_w;
            }
        }
        rows.push(row);
    }

    let mut out = String::new();
    let format_row = |cols: &[&str; 11]| -> String {
        format!(
            "{}  {}  {}  {}  {}  {}  {}  {}  {}  {}  {}\n",
            pad_cell(cols[0], widths[0]),
            pad_cell(cols[1], widths[1]),
            pad_cell(cols[2], widths[2]),
            pad_cell(cols[3], widths[3]),
            pad_cell(cols[4], widths[4]),
            pad_cell(cols[5], widths[5]),
            pad_cell(cols[6], widths[6]),
            pad_cell(cols[7], widths[7]),
            pad_cell(cols[8], widths[8]),
            pad_cell(cols[9], widths[9]),
            cols[10],
        )
    };
    out.push_str(&format_row(&headers));
    for row in &rows {
        let refs = [
            row[0].as_str(),
            row[1].as_str(),
            row[2].as_str(),
            row[3].as_str(),
            row[4].as_str(),
            row[5].as_str(),
            row[6].as_str(),
            row[7].as_str(),
            row[8].as_str(),
            row[9].as_str(),
            row[10].as_str(),
        ];
        out.push_str(&format_row(&refs));
    }
    out
}

/// Formats `wells machine ls` statuses as an aligned table.
pub fn format_machines_table(machines: &[MachineStatus]) -> String {
    let headers = [
        "ALIAS",
        "HOST",
        "STATUS",
        "SESSIONS",
        "LOCAL SOCKET",
        "REMOTE SOCKET",
    ];
    let mut rows: Vec<[String; 6]> = Vec::with_capacity(machines.len());
    let mut widths = headers.map(str::len);

    for m in machines {
        let host_display = match m.port {
            Some(port) => format!("{}:{port}", m.host),
            None => m.host.clone(),
        };
        let row = [
            m.alias.clone(),
            host_display,
            m.health.label().to_owned(),
            m.session_count
                .map(|c| c.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            m.local_socket.display().to_string(),
            m.remote_socket.clone(),
        ];
        for (i, cell) in row.iter().enumerate() {
            if cell.len() > widths[i] {
                widths[i] = cell.len();
            }
        }
        rows.push(row);
    }

    let mut out = String::new();
    out.push_str(&format!(
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {}\n",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
    ));
    for row in rows {
        out.push_str(&format!(
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {}\n",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use wells_core::MachineHealth;
    use wells_protocol::{
        AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionInfo,
    };

    use super::*;

    #[test]
    fn formats_federated_sessions_table_with_machine_column() {
        let sessions = vec![
            FederatedSession {
                machine: "local".to_owned(),
                session: SessionInfo {
                    id: SessionId::new("a1b2c3d4"),
                    address: Some("t1".to_owned()),
                    name: Some("dev".to_owned()),
                    labels: std::collections::BTreeMap::new(),
                    command: vec!["zsh".to_owned()],
                    cwd: "/tmp".to_owned(),
                    cols: DEFAULT_COLS,
                    rows: DEFAULT_ROWS,
                    process: ProcessState::Running { pid: 100 },
                    status: AgentStatus {
                        state: AgentState::Working,
                        app: Some("claude".to_owned()),
                        message: None,
                        updated_at_ms: 1,
                        attention: None,
                    },
                    meta: SessionMeta {
                        agent_kind: Some(wells_protocol::AgentKind::Claude),
                        role: TeamRole::Lead,
                        team_name: Some("core".to_owned()),
                        ..SessionMeta::default()
                    },
                    created_at_ms: 1,
                },
            },
            FederatedSession {
                machine: "gpu-01".to_owned(),
                session: SessionInfo {
                    id: SessionId::new("deadbeef"),
                    address: Some("t2".to_owned()),
                    name: Some("trainer".to_owned()),
                    labels: std::collections::BTreeMap::new(),
                    command: vec!["python3".to_owned(), "train.py".to_owned()],
                    cwd: "/srv".to_owned(),
                    cols: DEFAULT_COLS,
                    rows: DEFAULT_ROWS,
                    process: ProcessState::Running { pid: 999 },
                    status: AgentStatus {
                        state: AgentState::Blocked,
                        app: Some("codex".to_owned()),
                        message: Some("approve".to_owned()),
                        updated_at_ms: 2,
                        attention: None,
                    },
                    meta: SessionMeta {
                        agent_kind: Some(wells_protocol::AgentKind::Codex),
                        role: TeamRole::Worker,
                        team_name: Some("core".to_owned()),
                        ..SessionMeta::default()
                    },
                    created_at_ms: 2,
                },
            },
        ];

        let table = format_federated_sessions_table(&sessions);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("MACHINE"));
        assert!(lines[0].contains("ADDR"));
        assert!(lines[0].contains("ID"));
        assert!(lines[0].contains("AGENT"));
        assert!(lines[0].contains("ROLE"));
        assert!(lines[0].contains("COMMAND"));
        assert!(lines[1].starts_with("local"));
        assert!(lines[1].contains("t1"));
        assert!(lines[1].contains("a1b2c3d4"));
        assert!(lines[1].contains("✦ claude"));
        assert!(lines[1].contains("LEAD:core"));
        assert!(lines[2].starts_with("gpu-01"));
        assert!(lines[2].contains("t2"));
        assert!(lines[2].contains("trainer"));
        assert!(lines[2].contains("⌘ codex"));
        assert!(lines[2].contains("WORKER:core"));
    }

    #[test]
    fn formats_machines_table_with_health_and_ports() {
        let rows = vec![
            MachineStatus {
                alias: "alpha".to_owned(),
                host: "dev@alpha.internal".to_owned(),
                port: Some(2222),
                remote_socket: "/tmp/wells/daemon.sock".to_owned(),
                local_socket: PathBuf::from("/tmp/w/m-alpha.sock"),
                health: MachineHealth::Online,
                daemon_pid: Some(4242),
                session_count: Some(3),
            },
            MachineStatus {
                alias: "beta".to_owned(),
                host: "dev@beta.internal".to_owned(),
                port: None,
                remote_socket: "/tmp/wells/daemon.sock".to_owned(),
                local_socket: PathBuf::from("/tmp/w/m-beta.sock"),
                health: MachineHealth::Offline {
                    reason: "down".to_owned(),
                },
                daemon_pid: None,
                session_count: None,
            },
        ];

        let rendered = format_machines_table(&rows);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("ALIAS"));
        assert!(lines[1].contains("dev@alpha.internal:2222"));
        assert!(lines[1].contains("online"));
        assert!(lines[1].contains("3"));
        assert!(lines[2].contains("offline"));
    }
}

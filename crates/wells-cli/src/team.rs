use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::{Value, json};
use wells_core::{
    AgentRegistry, DEFAULT_HANDOFF_LINES, DaemonClient, GitWorktreeOutcome, HistoryFilter,
    ReviveTeamOverride, RuntimePaths, SessionRecord, TeamHierarchy, TeamMemberSnapshot,
    TeamMessage, TeamMessageKind, TeamRecipeMember, TeamRecord, TeamStore, build_handoff_payload,
    build_revive_spawn_params, create_git_worktree, ensure_running, format_team_message,
    git_status_short, load_team_recipe, now_epoch_ms, query_history, resolve_record, scan_records,
    sessions_dir,
};
use wells_protocol::{
    AgentKind, ProcessState, SessionId, SessionInfo, SessionListParams, SessionReadParams,
    SessionRemoveParams, SessionSendParams, SessionSpawnParams, SessionUpdateMetaParams, TeamRole,
};

use crate::logs::format_timestamp_utc;
use crate::warn_on_version_mismatch;

#[derive(Debug, Subcommand)]
pub enum TeamCommand {
    /// Create a new cross-agent team (optionally binding an existing session as Team Lead).
    Create {
        /// Human-readable team name.
        name: String,

        /// Existing session (name, exact ID, or unique prefix) to bind as Team Lead.
        #[arg(long, value_name = "TARGET")]
        lead: Option<String>,

        /// Default working directory for the team (defaults to current directory).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Optional free-form notes describing the team's mission.
        #[arg(long, value_name = "TEXT")]
        notes: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// List persisted cross-agent teams.
    Ls {
        /// Include archived teams.
        #[arg(long)]
        all: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Display a team's lead, hierarchical member tree, statuses, hashes, and worktrees.
    Status {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Spawn a new coding agent session inside an existing team.
    Spawn {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Coding-agent kind (agy, claude, codex, grok, gemini, cursor, opencode, shell, or custom).
        #[arg(long, value_name = "KIND")]
        agent: AgentKind,

        /// Optional human-readable unique session name.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Collaboration role inside the team (worker or lead; defaults to worker).
        #[arg(long, value_name = "ROLE")]
        role: Option<TeamRole>,

        /// Short summary of this member's assigned task.
        #[arg(long, value_name = "DESC")]
        task: Option<String>,

        /// Create an isolated git worktree under `.worktrees/wells-<team>-<name>` before spawning.
        #[arg(long)]
        worktree: bool,

        /// Override working directory (defaults to the team's cwd).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Explicit command and arguments (defaults to the adapter's CLI binary).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Send a directed message to a running team member and log it to the team mailbox.
    Msg {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Target member name, exact session ID, or unique ID prefix.
        target: String,

        /// Message text to deliver.
        message: String,

        /// Optional explicit sender label (defaults to current $WELLS_SESSION_ID or "operator").
        #[arg(long, value_name = "SENDER")]
        from: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Broadcast a message to all currently running team members (excluding sender).
    Broadcast {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Message text to broadcast.
        message: String,

        /// Optional explicit sender label (defaults to current $WELLS_SESSION_ID or "operator").
        #[arg(long, value_name = "SENDER")]
        from: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Hand off context (recent VT100 output + git status + note) from one member to another.
    Handoff {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Source member name, exact session ID, or unique ID prefix.
        #[arg(long, value_name = "SRC")]
        from: String,

        /// Destination running member name, exact session ID, or unique ID prefix.
        #[arg(long, value_name = "DST")]
        to: String,

        /// Optional human or lead handoff note.
        #[arg(long, value_name = "TEXT")]
        note: Option<String>,

        /// Number of trailing VT100 lines to include from the source session (default 40).
        #[arg(long, value_name = "N")]
        lines: Option<usize>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Promote a session to Team Lead (demoting the previous lead to worker if running).
    Promote {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Target session name, exact ID, or unique prefix.
        target: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Revive exited/offline members of a team (Lead first, then Workers) using persisted session hashes.
    Revive {
        /// Team name, exact ID, or unique ID prefix.
        team: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Instantiate a cross-agent team from a reusable Team Recipe (`~/.config/wells/teams/<recipe>.json`).
    Up {
        /// Recipe name (looks up `<recipe>.json` in `~/.config/wells/teams` or `$WELLS_TEAMS_CONFIG_DIR`).
        recipe: String,

        /// Override the team's default working directory.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug)]
struct TeamListItem {
    team: TeamRecord,
    running_count: usize,
    total_count: usize,
}

impl TeamListItem {
    fn to_json(&self) -> Value {
        json!({
            "team": self.team,
            "running_count": self.running_count,
            "total_count": self.total_count,
        })
    }
}

#[derive(Debug)]
struct RevivedMemberSummary {
    resumed_from: SessionId,
    used_native_hash: bool,
    command: Vec<String>,
    session: SessionInfo,
}

impl RevivedMemberSummary {
    fn to_json(&self) -> Value {
        json!({
            "resumed_from": self.resumed_from,
            "used_native_hash": self.used_native_hash,
            "command": self.command,
            "session": self.session,
        })
    }
}

#[derive(Debug)]
struct BroadcastDelivery {
    session_id: SessionId,
    name: Option<String>,
    bytes_written: usize,
}

impl BroadcastDelivery {
    fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("session_id".to_owned(), json!(self.session_id));
        if let Some(ref name) = self.name {
            obj.insert("name".to_owned(), json!(name));
        }
        obj.insert("bytes_written".to_owned(), json!(self.bytes_written));
        Value::Object(obj)
    }
}

pub fn run_team_command(
    socket_override: Option<PathBuf>,
    autostart: bool,
    action: TeamCommand,
) -> ExitCode {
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

    runtime.block_on(async move {
        match action {
            TeamCommand::Create {
                name,
                lead,
                cwd,
                notes,
                json,
            } => {
                handle_team_create(
                    paths,
                    socket_override,
                    autostart,
                    name,
                    lead,
                    cwd,
                    notes,
                    json,
                )
                .await
            }
            TeamCommand::Ls { all, json } => handle_team_ls(paths, all, json).await,
            TeamCommand::Status { team, json } => handle_team_status(paths, team, json).await,
            TeamCommand::Spawn {
                team,
                agent,
                name,
                role,
                task,
                worktree,
                cwd,
                json,
                command,
            } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_spawn(
                    paths, team, agent, name, role, task, worktree, cwd, command, json,
                )
                .await
            }
            TeamCommand::Msg {
                team,
                target,
                message,
                from,
                json,
            } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_msg(paths, team, target, message, from, json).await
            }
            TeamCommand::Broadcast {
                team,
                message,
                from,
                json,
            } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_broadcast(paths, team, message, from, json).await
            }
            TeamCommand::Handoff {
                team,
                from,
                to,
                note,
                lines,
                json,
            } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_handoff(paths, team, from, to, note, lines, json).await
            }
            TeamCommand::Promote { team, target, json } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_promote(paths, team, target, json).await
            }
            TeamCommand::Revive { team, json } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_revive(paths, team, json).await
            }
            TeamCommand::Up { recipe, cwd, json } => {
                if let Err(code) =
                    ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
                {
                    return code;
                }
                handle_team_up(paths, recipe, cwd, json).await
            }
        }
    })
}

pub fn handle_history(
    socket_override: Option<PathBuf>,
    agent: Option<AgentKind>,
    team: Option<String>,
    cwd: Option<String>,
    limit: Option<usize>,
    as_json: bool,
) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let filter = HistoryFilter {
        agent_kind: agent,
        team,
        cwd_contains: cwd,
        limit,
    };
    let records = match query_history(&paths.state_dir, &filter) {
        Ok(records) => records,
        Err(err) => {
            eprintln!("error: failed to query session history: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        let doc = json!({ "sessions": records });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("history JSON serialization")
        );
    } else if records.is_empty() {
        println!("No matching historical sessions found.");
    } else {
        let registry = AgentRegistry::load_default();
        print!("{}", format_history_table(&records, &registry));
    }
    ExitCode::SUCCESS
}

pub async fn handle_resume(
    paths: RuntimePaths,
    target: String,
    new_name: Option<String>,
    cwd: Option<PathBuf>,
    as_json: bool,
) -> ExitCode {
    let scan = match scan_records(&paths.state_dir) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("error: failed to read session records: {err}");
            return ExitCode::FAILURE;
        }
    };
    let record = match resolve_record(&scan.records, &target) {
        Ok(record) => record.clone(),
        Err(err) => {
            eprintln!(
                "error: {} (searched {})",
                err.message,
                sessions_dir(&paths.state_dir).display()
            );
            return ExitCode::FAILURE;
        }
    };

    let cwd_override = match resolve_optional_dir(cwd) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let registry = AgentRegistry::load_default();
    let spec = build_revive_spawn_params(&record, &registry, new_name.clone(), cwd_override, None);

    // If reusing the original name and the exited record still lingers in the live daemon,
    // remove the exited registry entry first so the revived session can reclaim its name cleanly.
    if new_name.is_none()
        && let Ok(list) = client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await
        && let Some(exited) = list
            .sessions
            .iter()
            .find(|s| s.id == record.id && s.process.is_exited())
    {
        let _ = client
            .session_remove(&SessionRemoveParams {
                target: exited.id.to_string(),
                force: false,
            })
            .await;
    }

    let spawned = match client.session_spawn(&spec.spawn_params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    // If the original session belonged to a persisted team, update the team's member linkage.
    if let Some(ref tid) = record.meta.team_id
        && let Ok(store) = TeamStore::open(&paths)
        && store.load(tid).ok().flatten().is_some()
    {
        let _ = store.replace_member(tid, &record.id, spawned.session.id.clone(), true);
    }

    if as_json {
        let doc = json!({
            "resumed_from": spec.resumed_from,
            "used_native_hash": spec.used_native_hash,
            "command": spec.spawn_params.command,
            "session": spawned.session,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("resume JSON serialization")
        );
    } else {
        let label = format_session_label(&spawned.session.id, spawned.session.name.as_deref());
        let mode = if spec.used_native_hash {
            "native hash resume"
        } else {
            "command re-run"
        };
        println!("resumed {} -> {label} ({mode})", spec.resumed_from);
    }
    ExitCode::SUCCESS
}

async fn ensure_daemon_ready(
    paths: &RuntimePaths,
    socket_override: Option<&Path>,
    autostart: bool,
) -> Result<(), ExitCode> {
    let exe_path = std::env::current_exe().map_err(|err| {
        eprintln!("error: failed to locate current `wells` executable: {err}");
        ExitCode::FAILURE
    })?;
    match ensure_running(&exe_path, paths, socket_override, autostart).await {
        Ok(status) => {
            warn_on_version_mismatch(&status);
            Ok(())
        }
        Err(err) => {
            eprintln!("error: {err}");
            Err(ExitCode::FAILURE)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_team_create(
    paths: RuntimePaths,
    socket_override: Option<PathBuf>,
    autostart: bool,
    name: String,
    lead: Option<String>,
    cwd: Option<PathBuf>,
    notes: Option<String>,
    as_json: bool,
) -> ExitCode {
    let cwd_str = match resolve_cwd_or_current(cwd) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut bound_lead: Option<SessionInfo> = None;
    let mut daemon_client: Option<DaemonClient> = None;

    if let Some(lead_target) = lead {
        if let Err(code) = ensure_daemon_ready(&paths, socket_override.as_deref(), autostart).await
        {
            return code;
        }
        let mut client = match DaemonClient::connect(&paths.socket_path).await {
            Ok(client) => client,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };
        let resolved = match client.session_get(&lead_target).await {
            Ok(res) => res.session,
            Err(err) => {
                eprintln!("error: failed to resolve --lead {lead_target:?}: {err}");
                return ExitCode::FAILURE;
            }
        };
        bound_lead = Some(resolved);
        daemon_client = Some(client);
    } else if let Ok(env_sid) = std::env::var("WELLS_SESSION_ID") {
        let trimmed = env_sid.trim();
        if !trimmed.is_empty()
            && let Ok(mut client) = DaemonClient::connect(&paths.socket_path).await
            && let Ok(res) = client.session_get(trimmed).await
            && res.session.process.is_running()
        {
            bound_lead = Some(res.session);
            daemon_client = Some(client);
        }
    }

    let lead_id = bound_lead.as_ref().map(|s| s.id.clone());
    let team = match store.create_team(&name, &cwd_str, lead_id, notes) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut updated_lead = bound_lead;
    if let (Some(lead_info), Some(mut client)) = (updated_lead.as_ref(), daemon_client) {
        match client
            .session_update_meta(&SessionUpdateMetaParams {
                target: lead_info.id.to_string(),
                team_id: Some(team.team_id.clone()),
                team_name: Some(team.name.clone()),
                role: Some(TeamRole::Lead),
                ..Default::default()
            })
            .await
        {
            Ok(res) => updated_lead = Some(res.session),
            Err(err) => {
                eprintln!(
                    "warning: created team {} but failed to update lead metadata: {err}",
                    team.team_id
                );
            }
        }
    }

    if as_json {
        let doc = json!({
            "team": team,
            "lead_session": updated_lead,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team create JSON serialization")
        );
    } else {
        match updated_lead {
            Some(ref lead_info) => println!(
                "created team {} ({}) with lead {}",
                team.name,
                team.team_id,
                format_session_label(&lead_info.id, lead_info.name.as_deref())
            ),
            None => println!("created team {} ({})", team.name, team.team_id),
        }
    }
    ExitCode::SUCCESS
}

async fn handle_team_ls(paths: RuntimePaths, include_archived: bool, as_json: bool) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let teams = match store.list_teams(include_archived) {
        Ok(teams) => teams,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let live_sessions = fetch_live_sessions_best_effort(&paths).await;
    let persisted_records = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();

    let items: Vec<TeamListItem> = teams
        .into_iter()
        .map(|team| {
            let h = TeamHierarchy::build(&team, &live_sessions, &persisted_records, &registry);
            TeamListItem {
                team,
                running_count: h.running_count,
                total_count: h.total_count,
            }
        })
        .collect();

    if as_json {
        let json_items: Vec<Value> = items.iter().map(TeamListItem::to_json).collect();
        let doc = json!({ "teams": json_items });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team ls JSON serialization")
        );
    } else if items.is_empty() {
        println!("No teams found. Create one with `wells team create <name>`.");
    } else {
        print!("{}", format_team_list_table(&items));
    }
    ExitCode::SUCCESS
}

async fn handle_team_status(paths: RuntimePaths, team_target: String, as_json: bool) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let live_sessions = fetch_live_sessions_best_effort(&paths).await;
    let persisted_records = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();
    let hierarchy = TeamHierarchy::build(&team, &live_sessions, &persisted_records, &registry);

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hierarchy).expect("team status JSON serialization")
        );
    } else {
        print!("{}", format_team_status_tree(&hierarchy, &registry));
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
async fn handle_team_spawn(
    paths: RuntimePaths,
    team_target: String,
    agent: AgentKind,
    name: Option<String>,
    role: Option<TeamRole>,
    task: Option<String>,
    worktree: bool,
    cwd: Option<PathBuf>,
    command: Vec<String>,
    as_json: bool,
) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let effective_role = role.unwrap_or(TeamRole::Worker);
    let base_cwd = match resolve_optional_dir(cwd) {
        Ok(Some(dir)) => dir,
        Ok(None) => team.cwd.clone(),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let registry = AgentRegistry::load_default();
    let resolved_command = resolve_member_command(&registry, &agent, command);

    let mut worktree_outcome: Option<GitWorktreeOutcome> = None;
    let (spawn_cwd, worktree_path) = if worktree {
        let member_slug = name
            .clone()
            .unwrap_or_else(|| format!("{}-{:04x}", agent.as_str(), now_epoch_ms() & 0xffff));
        match create_git_worktree(Path::new(&base_cwd), &team.name, &member_slug) {
            Ok(outcome) => {
                let wt_str = outcome.worktree_path.to_string_lossy().into_owned();
                worktree_outcome = Some(outcome);
                (wt_str.clone(), Some(wt_str))
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        (base_cwd, None)
    };

    let parent_session_id = if effective_role == TeamRole::Lead {
        None
    } else {
        team.lead_session_id.clone().or_else(|| {
            std::env::var("WELLS_SESSION_ID")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(SessionId::new)
        })
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let spawn_params = SessionSpawnParams {
        name,
        command: resolved_command,
        cwd: Some(spawn_cwd),
        env: BTreeMap::new(),
        cols: None,
        rows: None,
        agent_kind: Some(agent),
        team_id: Some(team.team_id.clone()),
        team_name: Some(team.name.clone()),
        role: Some(effective_role),
        parent_session_id,
        agent_session_hash: None,
        task_summary: task,
        worktree_path,
        labels: BTreeMap::new(),
    };

    let spawned = match client.session_spawn(&spawn_params).await {
        Ok(res) => res.session,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let previous_lead = team.lead_session_id.clone();
    let updated_team = match store.add_member(
        &team.team_id,
        spawned.id.clone(),
        effective_role == TeamRole::Lead,
    ) {
        Ok(t) => t,
        Err(err) => {
            eprintln!(
                "error: spawned session {} but failed to update team store: {err}",
                spawned.id
            );
            return ExitCode::FAILURE;
        }
    };

    // If a new lead was spawned and replaced an existing running lead, demote old lead to worker.
    if effective_role == TeamRole::Lead
        && let Some(old_lead) = previous_lead
        && old_lead != spawned.id
    {
        let _ = client
            .session_update_meta(&SessionUpdateMetaParams {
                target: old_lead.to_string(),
                role: Some(TeamRole::Worker),
                ..Default::default()
            })
            .await;
    }

    if as_json {
        let doc = json!({
            "team": updated_team,
            "session": spawned,
            "worktree": worktree_outcome,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team spawn JSON serialization")
        );
    } else {
        let label = format_session_label(&spawned.id, spawned.name.as_deref());
        let kind = spawned
            .meta
            .agent_kind
            .as_ref()
            .map(AgentKind::as_str)
            .unwrap_or("shell");
        println!(
            "spawned {} {label} ({kind}) in team {} ({})",
            effective_role, updated_team.name, updated_team.team_id
        );
        if let Some(ref wt) = worktree_outcome {
            println!(
                "  worktree: {} (branch {})",
                wt.worktree_path.display(),
                wt.branch_name
            );
        }
    }
    ExitCode::SUCCESS
}

async fn handle_team_msg(
    paths: RuntimePaths,
    team_target: String,
    target: String,
    message: String,
    from: Option<String>,
    as_json: bool,
) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let live_sessions = match client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let persisted = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();
    let hierarchy = TeamHierarchy::build(&team, &live_sessions, &persisted, &registry);

    let recipient = match hierarchy.resolve_member(&target) {
        Ok(member) => member,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if !recipient.is_running() {
        eprintln!(
            "error: team member {} is not currently running",
            recipient.display_label()
        );
        return ExitCode::FAILURE;
    }

    let (from_label, _) = resolve_sender(from, &live_sessions, &hierarchy);
    let formatted = format_team_message(&from_label, &team.name, false, &message);

    let send_res = match client
        .session_send(&SessionSendParams {
            target: recipient.session_id.to_string(),
            text: Some(formatted),
            no_enter: false,
            keys: Vec::new(),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let log_entry = TeamMessage {
        timestamp_ms: now_epoch_ms(),
        from: from_label.clone(),
        to: Some(recipient.display_label().to_owned()),
        kind: TeamMessageKind::Msg,
        body: message,
    };
    if let Err(err) = store.record_message(&team.team_id, &log_entry) {
        eprintln!("warning: message delivered but failed to write team mailbox: {err}");
    }

    if as_json {
        let doc = json!({
            "team_id": team.team_id,
            "from": from_label,
            "to": recipient.display_label(),
            "session_id": send_res.session_id,
            "bytes_written": send_res.bytes_written,
            "message": log_entry,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team msg JSON serialization")
        );
    } else {
        println!(
            "sent message from {from_label} to {} ({} bytes)",
            recipient.display_label(),
            send_res.bytes_written
        );
    }
    ExitCode::SUCCESS
}

async fn handle_team_broadcast(
    paths: RuntimePaths,
    team_target: String,
    message: String,
    from: Option<String>,
    as_json: bool,
) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let live_sessions = match client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let persisted = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();
    let hierarchy = TeamHierarchy::build(&team, &live_sessions, &persisted, &registry);

    let (from_label, sender_session_id) = resolve_sender(from, &live_sessions, &hierarchy);
    let formatted = format_team_message(&from_label, &team.name, true, &message);

    let mut delivered: Vec<BroadcastDelivery> = Vec::new();
    for member in hierarchy.all_members() {
        if !member.is_running() {
            continue;
        }
        if sender_session_id.as_ref() == Some(&member.session_id) {
            continue;
        }
        match client
            .session_send(&SessionSendParams {
                target: member.session_id.to_string(),
                text: Some(formatted.clone()),
                no_enter: false,
                keys: Vec::new(),
            })
            .await
        {
            Ok(res) => delivered.push(BroadcastDelivery {
                session_id: res.session_id,
                name: member.name.clone(),
                bytes_written: res.bytes_written,
            }),
            Err(err) => {
                eprintln!(
                    "warning: failed to deliver broadcast to {}: {err}",
                    member.display_label()
                );
            }
        }
    }

    let log_entry = TeamMessage {
        timestamp_ms: now_epoch_ms(),
        from: from_label.clone(),
        to: None,
        kind: TeamMessageKind::Broadcast,
        body: message,
    };
    if let Err(err) = store.record_message(&team.team_id, &log_entry) {
        eprintln!("warning: broadcast delivered but failed to write team mailbox: {err}");
    }

    if as_json {
        let delivered_json: Vec<Value> = delivered.iter().map(BroadcastDelivery::to_json).collect();
        let doc = json!({
            "team_id": team.team_id,
            "from": from_label,
            "delivered": delivered_json,
            "message": log_entry,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team broadcast JSON serialization")
        );
    } else {
        println!(
            "broadcast from {from_label} delivered to {} running member(s) in team {}",
            delivered.len(),
            team.name
        );
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
async fn handle_team_handoff(
    paths: RuntimePaths,
    team_target: String,
    from_target: String,
    to_target: String,
    note: Option<String>,
    lines: Option<usize>,
    as_json: bool,
) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let live_sessions = match client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let persisted = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();
    let hierarchy = TeamHierarchy::build(&team, &live_sessions, &persisted, &registry);

    let src = match hierarchy.resolve_member(&from_target) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let dst = match hierarchy.resolve_member(&to_target) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if !dst.is_running() {
        eprintln!(
            "error: handoff destination {} is not currently running",
            dst.display_label()
        );
        return ExitCode::FAILURE;
    }

    let excerpt = if src.live {
        client
            .session_read(&SessionReadParams {
                target: src.session_id.to_string(),
                lines: Some(lines.unwrap_or(DEFAULT_HANDOFF_LINES)),
                raw: false,
            })
            .await
            .map(|r| r.content)
            .unwrap_or_default()
    } else {
        String::new()
    };

    let git_status = git_status_short(Path::new(&src.cwd));
    let payload = build_handoff_payload(
        src.display_label(),
        dst.display_label(),
        note.as_deref(),
        &excerpt,
        git_status.as_deref(),
    );

    let send_res = match client
        .session_send(&SessionSendParams {
            target: dst.session_id.to_string(),
            text: Some(payload.clone()),
            no_enter: false,
            keys: Vec::new(),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let log_entry = TeamMessage {
        timestamp_ms: now_epoch_ms(),
        from: src.display_label().to_owned(),
        to: Some(dst.display_label().to_owned()),
        kind: TeamMessageKind::Handoff,
        body: payload.clone(),
    };
    if let Err(err) = store.record_message(&team.team_id, &log_entry) {
        eprintln!("warning: handoff delivered but failed to write team mailbox: {err}");
    }

    if as_json {
        let doc = json!({
            "team_id": team.team_id,
            "from": src.display_label(),
            "from_session_id": src.session_id,
            "to": dst.display_label(),
            "to_session_id": dst.session_id,
            "bytes_written": send_res.bytes_written,
            "payload": payload,
            "message": log_entry,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team handoff JSON serialization")
        );
    } else {
        println!(
            "handed off context from {} -> {} ({} bytes)",
            src.display_label(),
            dst.display_label(),
            send_res.bytes_written
        );
    }
    ExitCode::SUCCESS
}

async fn handle_team_promote(
    paths: RuntimePaths,
    team_target: String,
    target: String,
    as_json: bool,
) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let live_sessions = match client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let persisted = scan_records(&paths.state_dir)
        .map(|s| s.records)
        .unwrap_or_default();
    let registry = AgentRegistry::load_default();
    let hierarchy = TeamHierarchy::build(&team, &live_sessions, &persisted, &registry);

    let new_lead_id = match hierarchy.resolve_member(&target) {
        Ok(member) => member.session_id.clone(),
        Err(_) => match client.session_get(&target).await {
            Ok(res) => res.session.id,
            Err(err) => {
                eprintln!("error: failed to resolve promotion target {target:?}: {err}");
                return ExitCode::FAILURE;
            }
        },
    };

    let (updated_team, previous_lead) = match store.promote_lead(&team.team_id, new_lead_id.clone())
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    // Demote old lead to Worker if it is still registered in the daemon.
    if let Some(ref prev_id) = previous_lead
        && prev_id != &new_lead_id
    {
        let _ = client
            .session_update_meta(&SessionUpdateMetaParams {
                target: prev_id.to_string(),
                role: Some(TeamRole::Worker),
                ..Default::default()
            })
            .await;
    }

    // Update new lead's live metadata if present in daemon.
    let _ = client
        .session_update_meta(&SessionUpdateMetaParams {
            target: new_lead_id.to_string(),
            team_id: Some(updated_team.team_id.clone()),
            team_name: Some(updated_team.name.clone()),
            role: Some(TeamRole::Lead),
            ..Default::default()
        })
        .await;

    if as_json {
        let doc = json!({
            "team": updated_team,
            "previous_lead": previous_lead,
            "new_lead": new_lead_id,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team promote JSON serialization")
        );
    } else {
        println!(
            "promoted {new_lead_id} to Team Lead of {} ({})",
            updated_team.name, updated_team.team_id
        );
    }
    ExitCode::SUCCESS
}

async fn handle_team_revive(paths: RuntimePaths, team_target: String, as_json: bool) -> ExitCode {
    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.find_team(&team_target) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let live_sessions = match client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let persisted = match scan_records(&paths.state_dir) {
        Ok(scan) => scan.records,
        Err(err) => {
            eprintln!("error: failed to read session records: {err}");
            return ExitCode::FAILURE;
        }
    };
    let registry = AgentRegistry::load_default();

    let live_by_id: HashMap<&SessionId, &SessionInfo> =
        live_sessions.iter().map(|s| (&s.id, s)).collect();
    let record_by_id: HashMap<&SessionId, &SessionRecord> =
        persisted.iter().map(|r| (&r.id, r)).collect();

    // Order members: Lead first, then Workers in team order.
    let mut ordered_members: Vec<(SessionId, bool)> = Vec::new();
    let mut seen: HashSet<SessionId> = HashSet::new();
    if let Some(ref lead_id) = team.lead_session_id
        && seen.insert(lead_id.clone())
    {
        ordered_members.push((lead_id.clone(), true));
    }
    for member_id in &team.member_session_ids {
        if seen.insert(member_id.clone()) {
            ordered_members.push((member_id.clone(), false));
        }
    }

    let mut skipped: Vec<SessionId> = Vec::new();
    let mut revived: Vec<RevivedMemberSummary> = Vec::new();
    let mut id_remap: HashMap<SessionId, SessionId> = HashMap::new();
    let mut effective_lead_id: Option<SessionId> = team.lead_session_id.clone();

    for (old_id, is_lead) in ordered_members {
        if let Some(live) = live_by_id.get(&old_id)
            && live.process.is_running()
        {
            skipped.push(old_id);
            continue;
        }

        let Some(record) = record_by_id.get(&old_id).copied() else {
            eprintln!(
                "warning: skipping member {old_id} in team {} (no persisted session record found)",
                team.name
            );
            continue;
        };

        // Remove exited daemon entry holding this ID/name before spawning its replacement.
        if let Some(exited) = live_by_id.get(&old_id)
            && exited.process.is_exited()
        {
            let _ = client
                .session_remove(&SessionRemoveParams {
                    target: old_id.to_string(),
                    force: false,
                })
                .await;
        }

        let remapped_parent = if is_lead {
            None
        } else {
            record
                .meta
                .parent_session_id
                .as_ref()
                .and_then(|p| id_remap.get(p).cloned())
                .or_else(|| effective_lead_id.clone())
        };

        let spec = build_revive_spawn_params(
            record,
            &registry,
            None,
            None,
            Some(ReviveTeamOverride {
                team_id: team.team_id.clone(),
                team_name: team.name.clone(),
                role: Some(if is_lead {
                    TeamRole::Lead
                } else {
                    TeamRole::Worker
                }),
                parent_session_id: remapped_parent,
            }),
        );

        let spawned = match client.session_spawn(&spec.spawn_params).await {
            Ok(res) => res.session,
            Err(err) => {
                eprintln!(
                    "error: failed to revive member {} ({}): {err}",
                    record.name.as_deref().unwrap_or(old_id.as_str()),
                    old_id
                );
                return ExitCode::FAILURE;
            }
        };

        if let Err(err) = store.replace_member(&team.team_id, &old_id, spawned.id.clone(), is_lead)
        {
            eprintln!(
                "error: revived {} but failed to update team store: {err}",
                spawned.id
            );
            return ExitCode::FAILURE;
        }

        if is_lead {
            effective_lead_id = Some(spawned.id.clone());
        }
        id_remap.insert(old_id, spawned.id.clone());

        revived.push(RevivedMemberSummary {
            resumed_from: spec.resumed_from,
            used_native_hash: spec.used_native_hash,
            command: spec.spawn_params.command,
            session: spawned,
        });
    }

    let updated_team = store.load(&team.team_id).ok().flatten().unwrap_or(team);

    if as_json {
        let revived_json: Vec<Value> = revived.iter().map(RevivedMemberSummary::to_json).collect();
        let doc = json!({
            "team": updated_team,
            "revived": revived_json,
            "skipped": skipped,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team revive JSON serialization")
        );
    } else {
        println!(
            "revived {} member(s) in team {} ({}) ({} already running skipped)",
            revived.len(),
            updated_team.name,
            updated_team.team_id,
            skipped.len()
        );
        for item in &revived {
            let label = format_session_label(&item.session.id, item.session.name.as_deref());
            let mode = if item.used_native_hash {
                "native hash"
            } else {
                "re-run"
            };
            println!(
                "  {} {} -> {label} [{mode}]",
                item.session.meta.role, item.resumed_from
            );
        }
    }
    ExitCode::SUCCESS
}

async fn handle_team_up(
    paths: RuntimePaths,
    recipe_name: String,
    cwd: Option<PathBuf>,
    as_json: bool,
) -> ExitCode {
    let recipe = match load_team_recipe(&recipe_name) {
        Ok(recipe) => recipe,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let base_cwd = match resolve_optional_dir(cwd) {
        Ok(Some(dir)) => dir,
        Ok(None) => match recipe.cwd.clone() {
            Some(dir) => {
                if !Path::new(&dir).is_dir() {
                    eprintln!("error: recipe working directory does not exist: {dir:?}");
                    return ExitCode::FAILURE;
                }
                dir
            }
            None => match resolve_cwd_or_current(None) {
                Ok(dir) => dir,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            },
        },
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let store = match TeamStore::open(&paths) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let team = match store.create_team(&recipe.name, &base_cwd, None, recipe.notes.clone()) {
        Ok(team) => team,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let registry = AgentRegistry::load_default();

    let mut lead_session: Option<SessionInfo> = None;
    if let Some(ref lead_spec) = recipe.lead {
        match spawn_recipe_member(
            &mut client,
            &store,
            &registry,
            &team,
            &base_cwd,
            lead_spec,
            TeamRole::Lead,
            None,
        )
        .await
        {
            Ok(session) => lead_session = Some(session),
            Err(err) => {
                eprintln!("error: failed to spawn recipe lead: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let lead_id = lead_session.as_ref().map(|s| s.id.clone());
    let mut worker_sessions: Vec<SessionInfo> = Vec::with_capacity(recipe.workers.len());
    for worker_spec in &recipe.workers {
        let role = worker_spec.role.unwrap_or(TeamRole::Worker);
        match spawn_recipe_member(
            &mut client,
            &store,
            &registry,
            &team,
            &base_cwd,
            worker_spec,
            role,
            lead_id.clone(),
        )
        .await
        {
            Ok(session) => worker_sessions.push(session),
            Err(err) => {
                eprintln!(
                    "error: failed to spawn recipe worker {:?}: {err}",
                    worker_spec
                        .name
                        .as_deref()
                        .unwrap_or(worker_spec.agent.as_str())
                );
                return ExitCode::FAILURE;
            }
        }
    }

    let updated_team = store.load(&team.team_id).ok().flatten().unwrap_or(team);

    if as_json {
        let doc = json!({
            "team": updated_team,
            "lead": lead_session,
            "workers": worker_sessions,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team up JSON serialization")
        );
    } else {
        println!(
            "started team {} ({}) from recipe {recipe_name:?} ({} lead, {} worker(s))",
            updated_team.name,
            updated_team.team_id,
            usize::from(lead_session.is_some()),
            worker_sessions.len()
        );
        if let Some(ref lead) = lead_session {
            println!(
                "  👑 lead: {}",
                format_session_label(&lead.id, lead.name.as_deref())
            );
        }
        for worker in &worker_sessions {
            println!(
                "  └─ worker: {}",
                format_session_label(&worker.id, worker.name.as_deref())
            );
        }
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
async fn spawn_recipe_member(
    client: &mut DaemonClient,
    store: &TeamStore,
    registry: &AgentRegistry,
    team: &TeamRecord,
    default_cwd: &str,
    member: &TeamRecipeMember,
    role: TeamRole,
    parent_session_id: Option<SessionId>,
) -> Result<SessionInfo, String> {
    let base_cwd = member.cwd.as_deref().unwrap_or(default_cwd).to_owned();
    let (spawn_cwd, worktree_path) = if member.worktree {
        let slug = member.name.clone().unwrap_or_else(|| {
            format!("{}-{:04x}", member.agent.as_str(), now_epoch_ms() & 0xffff)
        });
        let outcome = create_git_worktree(Path::new(&base_cwd), &team.name, &slug)
            .map_err(|err| err.to_string())?;
        let wt_str = outcome.worktree_path.to_string_lossy().into_owned();
        (wt_str.clone(), Some(wt_str))
    } else {
        (base_cwd, None)
    };

    let command = resolve_member_command(
        registry,
        &member.agent,
        member.command.clone().unwrap_or_default(),
    );

    let spawned = client
        .session_spawn(&SessionSpawnParams {
            name: member.name.clone(),
            command,
            cwd: Some(spawn_cwd),
            env: BTreeMap::new(),
            cols: None,
            rows: None,
            agent_kind: Some(member.agent.clone()),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(role),
            parent_session_id: if role == TeamRole::Lead {
                None
            } else {
                parent_session_id
            },
            agent_session_hash: None,
            task_summary: member.task.clone(),
            worktree_path,
            labels: BTreeMap::new(),
        })
        .await
        .map_err(|err| err.to_string())?
        .session;

    store
        .add_member(&team.team_id, spawned.id.clone(), role == TeamRole::Lead)
        .map_err(|err| err.to_string())?;
    Ok(spawned)
}

async fn fetch_live_sessions_best_effort(paths: &RuntimePaths) -> Vec<SessionInfo> {
    let Ok(mut client) = DaemonClient::connect(&paths.socket_path).await else {
        return Vec::new();
    };
    client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .map(|res| res.sessions)
        .unwrap_or_default()
}

fn resolve_member_command(
    registry: &AgentRegistry,
    agent: &AgentKind,
    explicit_command: Vec<String>,
) -> Vec<String> {
    if !explicit_command.is_empty() {
        return explicit_command;
    }
    let binary = registry
        .get(agent)
        .map(|a| a.cli_binary.clone())
        .unwrap_or_else(|| agent.as_str().to_owned());
    vec![binary]
}

fn resolve_sender(
    explicit_from: Option<String>,
    live_sessions: &[SessionInfo],
    hierarchy: &TeamHierarchy,
) -> (String, Option<SessionId>) {
    if let Some(raw) = explicit_from {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let sid = hierarchy
                .resolve_member(trimmed)
                .ok()
                .map(|m| m.session_id.clone());
            return (trimmed.to_owned(), sid);
        }
    }
    if let Ok(env_sid) = std::env::var("WELLS_SESSION_ID") {
        let trimmed = env_sid.trim();
        if !trimmed.is_empty() {
            if let Some(live) = live_sessions.iter().find(|s| s.id.as_str() == trimmed) {
                let label = live.name.clone().unwrap_or_else(|| live.id.to_string());
                return (label, Some(live.id.clone()));
            }
            return (trimmed.to_owned(), Some(SessionId::new(trimmed)));
        }
    }
    ("operator".to_owned(), None)
}

fn resolve_optional_dir(dir: Option<PathBuf>) -> Result<Option<String>, String> {
    let Some(path) = dir else {
        return Ok(None);
    };
    if !path.is_dir() {
        return Err(format!(
            "working directory does not exist or is not a directory: {}",
            path.display()
        ));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

fn resolve_cwd_or_current(dir: Option<PathBuf>) -> Result<String, String> {
    if let Some(resolved) = resolve_optional_dir(dir)? {
        return Ok(resolved);
    }
    let current = std::env::current_dir()
        .map_err(|err| format!("failed to determine current directory: {err}"))?;
    Ok(current.to_string_lossy().into_owned())
}

fn format_session_label(id: &SessionId, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{name} ({id})"),
        None => id.to_string(),
    }
}

fn format_team_list_table(items: &[TeamListItem]) -> String {
    let headers = ["TEAM ID", "NAME", "LEAD", "RUNNING", "MEMBERS", "CWD"];
    let mut rows: Vec<[String; 6]> = Vec::with_capacity(items.len());
    let mut widths = headers.map(|h| h.chars().count());

    for item in items {
        let row = [
            item.team.team_id.clone(),
            item.team.name.clone(),
            item.team
                .lead_session_id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "-".to_owned()),
            item.running_count.to_string(),
            item.total_count.to_string(),
            item.team.cwd.clone(),
        ];
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
        rows.push(row);
    }

    render_table(&headers, &rows, &widths)
}

pub(crate) fn format_team_status_tree(
    hierarchy: &TeamHierarchy,
    registry: &AgentRegistry,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Team: {} ({})  [{}/{} running]  cwd={}",
        hierarchy.team.name,
        hierarchy.team.team_id,
        hierarchy.running_count,
        hierarchy.total_count,
        hierarchy.team.cwd
    ));
    if let Some(ref notes) = hierarchy.team.notes {
        lines.push(format!("Notes: {notes}"));
    }

    let rows = hierarchy.tree_rows();
    if rows.is_empty() {
        lines.push("  (no members yet)".to_owned());
    } else {
        for (idx, (depth, member)) in rows.iter().enumerate() {
            let is_last_at_depth = !rows[idx + 1..]
                .iter()
                .take_while(|(next_d, _)| *next_d >= *depth)
                .any(|(next_d, _)| *next_d == *depth);

            let prefix = if *depth == 0 {
                "👑 LEAD  ".to_owned()
            } else {
                let indent = "   ".repeat(depth.saturating_sub(1));
                let branch = if is_last_at_depth {
                    "└─ "
                } else {
                    "├─ "
                };
                format!("{indent}{branch}")
            };

            lines.push(format!("{prefix}{}", format_member_line(member, registry)));
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn format_member_line(member: &TeamMemberSnapshot, registry: &AgentRegistry) -> String {
    let kind = member.agent_kind.as_ref().unwrap_or(&AgentKind::Shell);
    let glyph = registry
        .get(kind)
        .map(|a| a.icon_glyph.as_str())
        .unwrap_or("●");
    let label = format_session_label(&member.session_id, member.name.as_deref());
    let state_tag = match &member.process {
        ProcessState::Running { .. } if member.live => {
            format!("running/{}", member.status.state)
        }
        ProcessState::Running { .. } => "offline".to_owned(),
        ProcessState::Starting => "starting".to_owned(),
        ProcessState::Exited {
            exit_code: Some(code),
            ..
        } => format!("exited({code})"),
        ProcessState::Exited {
            signal: Some(sig), ..
        } => format!("exited({sig})"),
        ProcessState::Exited { .. } => "exited".to_owned(),
    };

    let mut parts = vec![
        format!("{glyph} {}", kind.as_str()),
        label,
        format!("[{state_tag}]"),
    ];
    if let Some(ref hash) = member.agent_session_hash {
        parts.push(format!("hash={hash}"));
    }
    if let Some(ref wt) = member.worktree_path {
        parts.push(format!("wt={wt}"));
    }
    if let Some(ref task) = member.task_summary {
        parts.push(format!("task={task:?}"));
    }
    parts.join("  ")
}

pub(crate) fn format_history_table(records: &[SessionRecord], registry: &AgentRegistry) -> String {
    let headers = [
        "ID", "NAME", "AGENT", "TEAM", "PROCESS", "HASH", "CREATED", "CWD",
    ];
    let mut rows: Vec<[String; 8]> = Vec::with_capacity(records.len());
    let mut widths = headers.map(|h| h.chars().count());

    for rec in records {
        let kind = rec.meta.agent_kind.as_ref().unwrap_or(&AgentKind::Shell);
        let glyph = registry
            .get(kind)
            .map(|a| a.icon_glyph.as_str())
            .unwrap_or("●");
        let team_cell = match (&rec.meta.team_name, &rec.meta.team_id) {
            (Some(name), _) => match rec.meta.role {
                TeamRole::Lead => format!("LEAD:{name}"),
                TeamRole::Worker => format!("WORKER:{name}"),
                TeamRole::Solo => name.clone(),
            },
            (None, Some(id)) => id.clone(),
            (None, None) => "-".to_owned(),
        };
        let proc_cell = match &rec.process {
            ProcessState::Starting => "starting".to_owned(),
            ProcessState::Running { pid } => format!("running({pid})"),
            ProcessState::Exited {
                exit_code: Some(code),
                ..
            } => format!("exited({code})"),
            ProcessState::Exited {
                signal: Some(sig), ..
            } => format!("exited({sig})"),
            ProcessState::Exited { .. } => "exited".to_owned(),
        };

        let row = [
            rec.id.to_string(),
            rec.name.clone().unwrap_or_else(|| "-".to_owned()),
            format!("{glyph} {}", kind.as_str()),
            team_cell,
            proc_cell,
            rec.meta
                .agent_session_hash
                .clone()
                .unwrap_or_else(|| "-".to_owned()),
            format_timestamp_utc(rec.created_at_ms),
            rec.cwd.clone(),
        ];
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
        rows.push(row);
    }

    render_table(&headers, &rows, &widths)
}

fn render_table<const N: usize>(
    headers: &[&str; N],
    rows: &[[String; N]],
    widths: &[usize; N],
) -> String {
    let pad = |text: &str, width: usize| -> String {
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
    };

    let mut out = String::new();
    for i in 0..N {
        if i > 0 {
            out.push_str("  ");
        }
        if i + 1 == N {
            out.push_str(headers[i]);
        } else {
            out.push_str(&pad(headers[i], widths[i]));
        }
    }
    out.push('\n');

    for row in rows {
        for i in 0..N {
            if i > 0 {
                out.push_str("  ");
            }
            if i + 1 == N {
                out.push_str(&row[i]);
            } else {
                out.push_str(&pad(&row[i], widths[i]));
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_protocol::{AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionMeta};

    #[test]
    fn format_team_status_tree_renders_lead_workers_hashes_and_worktrees() {
        let registry = AgentRegistry::builtin();
        let team = TeamRecord {
            schema_version: 1,
            team_id: "squad-001122".to_owned(),
            name: "squad".to_owned(),
            lead_session_id: Some(SessionId::new("lead0001")),
            member_session_ids: vec![SessionId::new("lead0001"), SessionId::new("work0001")],
            cwd: "/tmp/repo".to_owned(),
            created_at_ms: 1000,
            archived_at_ms: None,
            notes: Some("Cross-agent delivery".to_owned()),
        };

        let lead = SessionInfo {
            id: SessionId::new("lead0001"),
            address: Some("t1".to_owned()),
            name: Some("agy-lead".to_owned()),
            labels: BTreeMap::new(),
            command: vec!["agy".to_owned()],
            cwd: "/tmp/repo".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1000,
            process: ProcessState::Running { pid: 10 },
            status: AgentStatus {
                state: AgentState::Working,
                app: Some("agy".to_owned()),
                message: None,
                updated_at_ms: 1001,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Agy),
                team_id: Some("squad-001122".to_owned()),
                team_name: Some("squad".to_owned()),
                role: TeamRole::Lead,
                parent_session_id: None,
                agent_session_hash: Some("agy_h_1234".to_owned()),
                task_summary: Some("Orchestrate".to_owned()),
                foreground_agent: None,
                worktree_path: None,
            },
        };
        let worker_info = SessionInfo {
            id: SessionId::new("work0001"),
            address: Some("t2".to_owned()),
            name: Some("claude-api".to_owned()),
            labels: BTreeMap::new(),
            command: vec!["claude".to_owned()],
            cwd: "/tmp/repo/.worktrees/wells-squad-claude-api".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1010,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 1020,
            },
            status: AgentStatus {
                state: AgentState::Done,
                app: Some("claude".to_owned()),
                message: None,
                updated_at_ms: 1020,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("squad-001122".to_owned()),
                team_name: Some("squad".to_owned()),
                role: TeamRole::Worker,
                parent_session_id: Some(SessionId::new("lead0001")),
                agent_session_hash: Some("cl_h_5678".to_owned()),
                task_summary: Some("API routes".to_owned()),
                foreground_agent: None,
                worktree_path: Some("/tmp/repo/.worktrees/wells-squad-claude-api".to_owned()),
            },
        };
        let persisted = vec![SessionRecord::from_spawn(&worker_info, 1010)];
        let hierarchy = TeamHierarchy::build(&team, &[lead], &persisted, &registry);

        let rendered = format_team_status_tree(&hierarchy, &registry);
        assert!(
            rendered.contains("Team: squad (squad-001122)  [1/2 running]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Notes: Cross-agent delivery"),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                "👑 LEAD  ◈ agy  agy-lead (lead0001)  [running/working]  hash=agy_h_1234"
            ),
            "{rendered}"
        );
        assert!(rendered.contains("└─ ✦ claude  claude-api (work0001)  [exited(0)]  hash=cl_h_5678  wt=/tmp/repo/.worktrees/wells-squad-claude-api"), "{rendered}");
    }

    #[test]
    fn resolve_member_command_uses_adapter_binary_when_explicit_command_empty() {
        let registry = AgentRegistry::builtin();
        assert_eq!(
            resolve_member_command(&registry, &AgentKind::Claude, vec![]),
            vec!["claude"]
        );
        assert_eq!(
            resolve_member_command(&registry, &AgentKind::Cursor, vec![]),
            vec!["cursor-agent"]
        );
        assert_eq!(
            resolve_member_command(
                &registry,
                &AgentKind::Codex,
                vec!["/bin/sh".into(), "-c".into(), "echo hi".into()]
            ),
            vec!["/bin/sh", "-c", "echo hi"]
        );
    }
}

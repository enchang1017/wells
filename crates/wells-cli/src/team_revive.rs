use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};
use wells_core::resume_recovery::{claude_projects_root, plan_team_revive_with_recovery};
use wells_core::team_revive::{
    ReviveCandidate, ReviveInputs, ReviveSummary, SkipReason, TeamRevivePlan, member_label,
    revive_override, revive_parent,
};
use wells_core::{
    AgentRegistry, DaemonClient, RuntimePaths, TeamRecord, TeamStore, build_revive_spawn_params,
    scan_records, scan_recovery_records,
};
use wells_protocol::{SessionId, SessionInfo, SessionListParams, SessionRemoveParams};

struct Revived {
    resumed_from: SessionId,
    used_native_hash: bool,
    command: Vec<String>,
    session: SessionInfo,
}

impl Revived {
    fn to_json(&self) -> Value {
        json!({
            "resumed_from": self.resumed_from,
            "used_native_hash": self.used_native_hash,
            "command": self.command,
            "session": self.session,
        })
    }
}

fn skip_reason_id(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::AlreadyRunning => "already_running",
        SkipReason::ManuallyStopped => "manually_stopped",
        SkipReason::FolderMissing => "folder_missing",
        SkipReason::NotAgent => "command_not_agent",
        SkipReason::NoRecord => "no_record",
    }
}

async fn load_plan(
    paths: &RuntimePaths,
    team_target: &str,
) -> Result<(TeamStore, TeamRecord, TeamRevivePlan, DaemonClient), String> {
    let store = TeamStore::open(paths).map_err(|err| err.to_string())?;
    let team = store
        .find_team(team_target)
        .map_err(|err| err.to_string())?;
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .map_err(|err| err.to_string())?;
    let live = client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .map_err(|err| err.to_string())?
        .sessions;
    let records = scan_records(&paths.state_dir)
        .map_err(|err| format!("failed to read session records: {err}"))?
        .records;
    let recovery = scan_recovery_records(&paths.state_dir)
        .map_err(|err| format!("failed to read recovery records: {err}"))?
        .records;
    let inputs = ReviveInputs {
        team: &team,
        records: &records,
        recovery: &recovery,
        live: &live,
    };
    let projects = claude_projects_root(|key| std::env::var(key).ok());
    let plan =
        plan_team_revive_with_recovery(&inputs, |dir| Path::new(dir).is_dir(), projects.as_deref());
    Ok((store, team, plan, client))
}

async fn spawn_candidate(
    client: &mut DaemonClient,
    team: &TeamRecord,
    candidate: &ReviveCandidate,
    parent: Option<SessionId>,
    registry: &AgentRegistry,
) -> Result<Revived, String> {
    if candidate.remove_exited_entry
        && let Err(err) = client
            .session_remove(&SessionRemoveParams {
                target: candidate.old_id.to_string(),
                force: false,
            })
            .await
    {
        eprintln!(
            "warning: could not remove exited {}: {err}",
            candidate.old_id
        );
    }
    let overrides = revive_override(team, candidate, parent);
    let mut spec =
        build_revive_spawn_params(&candidate.record, registry, None, None, Some(overrides));
    spec.spawn_params.name = candidate.name.clone();
    let session = client
        .session_spawn(&spec.spawn_params)
        .await
        .map_err(|err| format!("{}: {err}", member_label(&candidate.record)))?
        .session;
    Ok(Revived {
        resumed_from: spec.resumed_from,
        used_native_hash: spec.used_native_hash,
        command: spec.spawn_params.command,
        session,
    })
}

async fn revive_all(
    client: &mut DaemonClient,
    store: &TeamStore,
    team: &TeamRecord,
    plan: &TeamRevivePlan,
    summary: &mut ReviveSummary,
) -> Vec<Revived> {
    let registry = AgentRegistry::load_default();
    let mut remap: HashMap<SessionId, SessionId> = HashMap::new();
    let mut lead = team.lead_session_id.clone();
    let mut revived = Vec::new();
    for candidate in &plan.revive {
        let parent = revive_parent(candidate, &remap, lead.as_ref());
        let item = match spawn_candidate(client, team, candidate, parent, &registry).await {
            Ok(item) => item,
            Err(message) => {
                eprintln!("error: failed to revive member {message}");
                summary.failures.push(message);
                continue;
            }
        };
        let new_id = item.session.id.clone();
        if let Err(err) =
            store.replace_member(&team.team_id, &candidate.old_id, new_id.clone(), true)
        {
            eprintln!("error: revived {new_id} but failed to update team store: {err}");
            summary.failures.push(format!("team update: {err}"));
        }
        if candidate.is_lead {
            lead = Some(new_id.clone());
        }
        remap.insert(candidate.old_id.clone(), new_id);
        summary.started += 1;
        revived.push(item);
    }
    revived
}

fn print_result(
    team: &TeamRecord,
    plan: &TeamRevivePlan,
    summary: &ReviveSummary,
    revived: &[Revived],
    as_json: bool,
) {
    if as_json {
        let running: Vec<&SessionId> = plan
            .skipped
            .iter()
            .filter(|(_, reason)| *reason == SkipReason::AlreadyRunning)
            .map(|(id, _)| id)
            .collect();
        let not_revived: Vec<Value> = plan
            .skipped
            .iter()
            .map(|(id, reason)| json!({ "session_id": id, "reason": skip_reason_id(*reason) }))
            .collect();
        let doc = json!({
            "team": team,
            "revived": revived.iter().map(Revived::to_json).collect::<Vec<_>>(),
            "skipped": running,
            "not_revived": not_revived,
            "failures": summary.failures,
            "started_fresh": summary.fresh,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("team revive JSON serialization")
        );
        return;
    }
    println!("{} ({})", summary.banner(&team.name), team.team_id);
    for item in revived {
        let label = item
            .session
            .name
            .clone()
            .unwrap_or_else(|| item.session.id.to_string());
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

pub(crate) async fn handle_team_revive(
    paths: RuntimePaths,
    team_target: String,
    as_json: bool,
) -> ExitCode {
    let (store, team, plan, mut client) = match load_plan(&paths, &team_target).await {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut summary = ReviveSummary::from_plan(&plan);
    let revived = revive_all(&mut client, &store, &team, &plan, &mut summary).await;
    let updated = store.load(&team.team_id).ok().flatten().unwrap_or(team);
    print_result(&updated, &plan, &summary, &revived, as_json);
    if summary.failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

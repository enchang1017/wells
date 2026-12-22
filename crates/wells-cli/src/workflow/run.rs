use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::json;
use wells_core::issues::{SystemGit, ensure_named_worktree};
use wells_core::skills::workflow::{PlannedMember, WorkflowError, WorkflowPlan};
use wells_core::{DaemonClient, RuntimePaths, TeamRecord, TeamStore, create_git_worktree};
use wells_protocol::{SessionId, SessionInfo};

use super::Request;
use super::list::fail;
use super::prepare::{Mode, prepare, search_path};
use crate::member_spawn::{MemberSpawn, spawn_member};
use crate::team::ensure_daemon_ready;

struct Launched {
    team: TeamRecord,
    worktree: Option<PathBuf>,
    sessions: Vec<(String, SessionInfo)>,
}

pub fn handle_run(socket: Option<PathBuf>, autostart: bool, req: &Request) -> ExitCode {
    let prepared = match prepare(req, Mode::Launch) {
        Ok(prepared) => prepared,
        Err(err) => return fail(&err),
    };
    let plan = prepared.plan;
    let missing = plan.missing_programs(&search_path());
    if !missing.is_empty() {
        return fail(&WorkflowError::Failed(format!(
            "agent CLI not found on PATH: {}; install it or pick another agent with --input",
            missing.join(", ")
        )));
    }
    let paths = match RuntimePaths::resolve(socket.as_deref()) {
        Ok(paths) => paths,
        Err(err) => return fail(&WorkflowError::Failed(err.to_string())),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => return fail(&WorkflowError::Failed(err.to_string())),
    };
    runtime.block_on(async move {
        if let Err(code) = ensure_daemon_ready(&paths, socket.as_deref(), autostart).await {
            return code;
        }
        match launch(&paths, &plan).await {
            Ok(launched) => report(&launched, req.json),
            Err(err) => fail(&WorkflowError::Failed(err)),
        }
    })
}

fn team_worktree(plan: &WorkflowPlan) -> Result<Option<PathBuf>, String> {
    let Some(tree) = &plan.team_worktree else {
        return Ok(None);
    };
    ensure_named_worktree(
        &plan.repo,
        &tree.folder,
        &tree.branch,
        &SystemGit::default(),
    )
    .map(|made| Some(made.path))
}

fn member_spawn(
    plan: &WorkflowPlan,
    team: &TeamRecord,
    shared: Option<&PathBuf>,
    member: &PlannedMember,
) -> Result<MemberSpawn, String> {
    if member.own_worktree {
        let made = create_git_worktree(&plan.repo, &team.name, &member.label())
            .map_err(|err| err.to_string())?;
        let path = made.worktree_path.to_string_lossy().into_owned();
        return Ok(MemberSpawn::from_planned(member, path.clone(), Some(path)));
    }
    let cwd = plan.member_cwd(member);
    let worktree = shared
        .filter(|tree| member.cwd.is_none() && cwd == **tree)
        .map(|tree| tree.to_string_lossy().into_owned());
    Ok(MemberSpawn::from_planned(
        member,
        cwd.to_string_lossy().into_owned(),
        worktree,
    ))
}

async fn launch(paths: &RuntimePaths, plan: &WorkflowPlan) -> Result<Launched, String> {
    let worktree = team_worktree(plan)?;
    let store = TeamStore::open(paths).map_err(|err| err.to_string())?;
    let team_cwd = plan.shared_cwd().to_string_lossy().into_owned();
    let team = store
        .create_team(&plan.team, &team_cwd, None, plan.notes.clone())
        .map_err(|err| err.to_string())?;
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .map_err(|err| err.to_string())?;
    let mut sessions = Vec::new();
    let mut lead_id: Option<SessionId> = None;
    for member in plan.members() {
        let spec = member_spawn(plan, &team, worktree.as_ref(), member)?;
        let session = spawn_member(paths, &mut client, &store, &team, &spec, lead_id.clone())
            .await
            .map_err(|err| format!("failed to start {}: {err}", member.label()))?;
        if member.role == wells_protocol::TeamRole::Lead {
            lead_id = Some(session.id.clone());
        }
        sessions.push((member.label(), session));
    }
    let team = store.load(&team.team_id).ok().flatten().unwrap_or(team);
    Ok(Launched {
        team,
        worktree,
        sessions,
    })
}

fn report(launched: &Launched, as_json: bool) -> ExitCode {
    if as_json {
        let members: Vec<_> = launched
            .sessions
            .iter()
            .map(|(name, s)| json!({"name": name, "session": s}))
            .collect();
        let doc = json!({
            "team": launched.team,
            "worktree": launched.worktree,
            "members": members,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    let members: Vec<String> = launched
        .sessions
        .iter()
        .map(|(name, s)| format!("{name} {}", s.id))
        .collect();
    println!(
        "started team {} ({}): {}",
        launched.team.name,
        launched.team.team_id,
        members.join(", ")
    );
    if let Some(tree) = &launched.worktree {
        println!("worktree: {}", tree.display());
    }
    println!("watch: wells team status {}", launched.team.name);
    ExitCode::SUCCESS
}

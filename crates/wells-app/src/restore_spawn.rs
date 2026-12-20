//! Daemon side of reopening a closed tab (F55, ADR-0042): checks the resume command, reuses a
//! running copy instead of starting a second one, and keeps the team membership.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use wells_core::{DaemonClient, RuntimePaths, TeamRecord, TeamStore};
use wells_protocol::{SessionInfo, SessionListParams, SessionRemoveParams, SessionSpawnParams};

use crate::closed_tabs::running_copy;

pub(crate) enum ResumePrep {
    Spawn(Box<ResumeSpawn>),
    Running(String),
}

pub(crate) struct ResumeSpawn {
    pub params: SessionSpawnParams,
    pub team: Option<(TeamStore, TeamRecord)>,
    pub warning: Option<String>,
}

fn check_command(params: &SessionSpawnParams) -> Result<(), String> {
    let binary = params
        .command
        .first()
        .ok_or_else(|| "Resume failed: the resume command is empty.".to_owned())?;
    let path = Path::new(binary);
    let executable = path.is_absolute()
        && path
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    if !executable {
        return Err(format!(
            "Resume failed: {binary} is not an executable absolute path."
        ));
    }
    match params.cwd.as_deref() {
        Some(cwd) if Path::new(cwd).is_dir() => Ok(()),
        Some(cwd) => Err(format!("Resume failed: the folder {cwd} no longer exists.")),
        None => Err("Resume failed: no working folder.".to_owned()),
    }
}

async fn free_name(
    client: &mut DaemonClient,
    live: &[SessionInfo],
    name: Option<String>,
    replaces: &str,
) -> Option<String> {
    let name = name?;
    let Some(holder) = live
        .iter()
        .find(|s| s.name.as_deref() == Some(name.as_str()))
    else {
        return Some(name);
    };
    if holder.process.is_exited() && holder.id.as_str() == replaces {
        let removed = client
            .session_remove(&SessionRemoveParams {
                target: replaces.to_owned(),
                force: false,
            })
            .await;
        if removed.is_ok() {
            return Some(name);
        }
    }
    let restored = format!("{name}-restored");
    (!live
        .iter()
        .any(|s| s.name.as_deref() == Some(restored.as_str())))
    .then_some(restored)
}

fn team_for(
    paths: &RuntimePaths,
    params: &mut SessionSpawnParams,
) -> (Option<(TeamStore, TeamRecord)>, Option<String>) {
    let Some(team_id) = params.team_id.clone() else {
        return (None, None);
    };
    let loaded = TeamStore::open(paths)
        .ok()
        .and_then(|store| match store.load(&team_id) {
            Ok(Some(record)) => Some((store, record)),
            _ => None,
        });
    if loaded.is_some() {
        return (loaded, None);
    }
    let label = params.team_name.clone().unwrap_or_else(|| team_id.clone());
    params.team_id = None;
    params.team_name = None;
    params.role = None;
    params.parent_session_id = None;
    (
        None,
        Some(format!(
            "Team {label} no longer exists; the session was reopened on its own."
        )),
    )
}

pub(crate) async fn prepare_resume(
    paths: &RuntimePaths,
    client: &mut DaemonClient,
    mut params: SessionSpawnParams,
    replaces: &str,
) -> Result<ResumePrep, String> {
    check_command(&params)?;
    let live = client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .map_err(|err| format!("Resume failed: {err}"))?
        .sessions;
    if let Some(running) = running_copy(
        replaces,
        params.agent_session_hash.as_deref(),
        params.agent_kind.as_ref(),
        &live,
    ) {
        return Ok(ResumePrep::Running(running));
    }
    params.name = free_name(client, &live, params.name.take(), replaces).await;
    let (team, warning) = team_for(paths, &mut params);
    Ok(ResumePrep::Spawn(Box::new(ResumeSpawn {
        params,
        team,
        warning,
    })))
}

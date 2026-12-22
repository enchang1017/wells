use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;

use wells_core::skills::workflow::{PlannedMember, WorkflowPlan};
use wells_core::{DaemonClient, RuntimePaths, TeamRecord, TeamStore};
use wells_protocol::{AgentKind, SessionId, SessionSpawnParams, TeamRole};

use crate::backend::{BackendEvent, FolderLaunch, LaunchDestination, resolve_adapter_executable};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchExtras {
    pub labels: BTreeMap<String, String>,
    pub task_summary: Option<String>,
    pub worktree_path: Option<String>,
    pub workers: Vec<WorkerLaunch>,
}

impl LaunchExtras {
    pub fn apply_to_lead(&self, params: &mut SessionSpawnParams) {
        params.labels.extend(self.labels.clone());
        params.task_summary.clone_from(&self.task_summary);
        params.worktree_path.clone_from(&self.worktree_path);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLaunch {
    pub name: Option<String>,
    pub command: Vec<String>,
    pub cwd: String,
    pub agent_kind: AgentKind,
    pub labels: BTreeMap<String, String>,
    pub task_summary: Option<String>,
    pub worktree_path: Option<String>,
}

impl WorkerLaunch {
    fn params(&self, team: &TeamRecord, lead: &SessionId) -> SessionSpawnParams {
        SessionSpawnParams {
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: Some(self.cwd.clone()),
            agent_kind: Some(self.agent_kind.clone()),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Worker),
            parent_session_id: Some(lead.clone()),
            task_summary: self.task_summary.clone(),
            worktree_path: self.worktree_path.clone(),
            labels: self.labels.clone(),
            ..Default::default()
        }
    }

    fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| self.agent_kind.as_str().to_owned())
    }
}

pub fn app_command(member: &PlannedMember) -> Vec<String> {
    let mut command = member.base_command.clone();
    command.extend(member.first_message.clone());
    command
}

fn app_labels(member: &PlannedMember) -> BTreeMap<String, String> {
    let mut labels = member.labels.clone();
    if member.first_message.is_some() {
        labels.extend(wells_core::FirstMessageOutcome::passed_as_arg().to_labels());
    }
    labels
}

pub struct MemberPlace {
    pub cwd: PathBuf,
    pub worktree: Option<PathBuf>,
}

pub fn folder_launch(plan: &WorkflowPlan, places: &[MemberPlace]) -> Option<FolderLaunch> {
    let mut members = plan.members().zip(places);
    let (lead, lead_place) = members.next()?;
    let to_str = |p: &Path| p.to_string_lossy().into_owned();
    let workers = members
        .map(|(member, place)| WorkerLaunch {
            name: member.name.clone(),
            command: app_command(member),
            cwd: to_str(&place.cwd),
            agent_kind: member.agent.clone(),
            labels: app_labels(member),
            task_summary: member.task.clone(),
            worktree_path: place.worktree.as_deref().map(to_str),
        })
        .collect();
    Some(FolderLaunch {
        cwd: to_str(&lead_place.cwd),
        destination: LaunchDestination::NewTeam(plan.team.clone()),
        name: lead.name.clone(),
        command: app_command(lead),
        agent_kind: Some(lead.agent.clone()),
        extras: Some(Box::new(LaunchExtras {
            labels: app_labels(lead),
            task_summary: lead.task.clone(),
            worktree_path: lead_place.worktree.as_deref().map(to_str),
            workers,
        })),
    })
}

pub async fn spawn_workers(
    client: &mut DaemonClient,
    paths: &RuntimePaths,
    team: &TeamRecord,
    lead: &SessionId,
    workers: &[WorkerLaunch],
    launcher_path: Option<&str>,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) {
    let store = match TeamStore::open(paths) {
        Ok(store) => store,
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!(
                "Workers for {} were not started: {err}",
                team.name
            )));
            return;
        }
    };
    let mut failures = Vec::new();
    for worker in workers {
        let mut params = worker.params(team, lead);
        if let Err(err) = resolve_adapter_executable(&mut params, &worker.cwd, launcher_path) {
            failures.push(format!("{}: {err}", worker.label()));
            continue;
        }
        match client.session_spawn(&params).await {
            Ok(res) => {
                if let Err(err) = store.add_member(&team.team_id, res.session.id, false) {
                    failures.push(format!("{}: {err}", worker.label()));
                }
            }
            Err(err) => failures.push(format!("{}: {err}", worker.label())),
        }
    }
    let message = if failures.is_empty() {
        format!("Started {} worker(s) in {}", workers.len(), team.name)
    } else {
        format!("Some workers did not start: {}", failures.join("; "))
    };
    let _ = event_tx.send(BackendEvent::Banner(message));
}

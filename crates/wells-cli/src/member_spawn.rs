use std::collections::BTreeMap;

use wells_core::skills::workflow::PlannedMember;
use wells_core::{
    DaemonClient, EventSubscription, FirstMessageMode, FirstMessageOutcome, RuntimePaths,
    TeamRecord, TeamStore,
};
use wells_protocol::{
    AgentKind, EventsSubscribeParams, SessionId, SessionInfo, SessionLabelParams,
    SessionSpawnParams, TeamRole,
};

use crate::templates::deliver_first_message_stdin;

#[derive(Debug, Clone)]
pub struct StdinMessage {
    pub message: String,
    pub timeout_ms: u64,
    pub ready_pattern: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MemberSpawn {
    pub name: Option<String>,
    pub agent: AgentKind,
    pub role: TeamRole,
    pub command: Vec<String>,
    pub cwd: String,
    pub worktree_path: Option<String>,
    pub task_summary: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub stdin: Option<StdinMessage>,
}

impl MemberSpawn {
    pub fn from_planned(
        member: &PlannedMember,
        cwd: String,
        worktree_path: Option<String>,
    ) -> Self {
        let mut labels = member.labels.clone();
        let stdin = match (&member.first_message, member.mode) {
            (Some(message), FirstMessageMode::Stdin) => {
                labels.extend(FirstMessageOutcome::pending().to_labels());
                Some(StdinMessage {
                    message: message.clone(),
                    timeout_ms: member.ready_timeout_ms,
                    ready_pattern: member.ready_pattern.clone(),
                })
            }
            (Some(_), FirstMessageMode::Arg) => {
                labels.extend(FirstMessageOutcome::passed_as_arg().to_labels());
                None
            }
            (None, _) => None,
        };
        Self {
            name: member.name.clone(),
            agent: member.agent.clone(),
            role: member.role,
            command: member.command(),
            cwd,
            worktree_path,
            task_summary: member.task.clone(),
            labels,
            stdin,
        }
    }

    fn params(&self, team: &TeamRecord, parent: Option<SessionId>) -> SessionSpawnParams {
        SessionSpawnParams {
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: Some(self.cwd.clone()),
            env: BTreeMap::new(),
            cols: None,
            rows: None,
            agent_kind: Some(self.agent.clone()),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(self.role),
            parent_session_id: if self.role == TeamRole::Lead {
                None
            } else {
                parent
            },
            agent_session_hash: None,
            task_summary: self.task_summary.clone(),
            worktree_path: self.worktree_path.clone(),
            labels: self.labels.clone(),
        }
    }
}

pub async fn spawn_member(
    paths: &RuntimePaths,
    client: &mut DaemonClient,
    store: &TeamStore,
    team: &TeamRecord,
    spec: &MemberSpawn,
    parent: Option<SessionId>,
) -> Result<SessionInfo, String> {
    let events = match &spec.stdin {
        Some(_) => Some(
            DaemonClient::connect(&paths.socket_path)
                .await
                .map_err(|err| err.to_string())?
                .events_subscribe(&EventsSubscribeParams { target: None })
                .await
                .map_err(|err| format!("failed to subscribe to daemon events: {err}"))?,
        ),
        None => None,
    };
    let session = client
        .session_spawn(&spec.params(team, parent))
        .await
        .map_err(|err| err.to_string())?
        .session;
    store
        .add_member(
            &team.team_id,
            session.id.clone(),
            spec.role == TeamRole::Lead,
        )
        .map_err(|err| err.to_string())?;
    if let (Some(stdin), Some(events)) = (&spec.stdin, events) {
        deliver_stdin(client, events, &session.id, stdin).await;
    }
    Ok(session)
}

async fn deliver_stdin(
    client: &mut DaemonClient,
    events: EventSubscription,
    session: &SessionId,
    stdin: &StdinMessage,
) {
    let outcome = deliver_first_message_stdin(
        client,
        events,
        session,
        &stdin.message,
        stdin.timeout_ms,
        stdin.ready_pattern.as_deref(),
    )
    .await;
    if outcome.is_failure() {
        eprintln!(
            "warning: first message for {session} was not delivered: {}",
            outcome.detail.as_deref().unwrap_or("unknown reason")
        );
    }
    if let Err(err) = client
        .session_label(&SessionLabelParams {
            target: session.as_str().to_owned(),
            set: outcome.to_labels(),
            remove: Vec::new(),
        })
        .await
    {
        eprintln!("warning: cannot record the first-message outcome on {session}: {err}");
    }
}

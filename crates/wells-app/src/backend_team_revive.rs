use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc as std_mpsc;

use tokio::sync::watch;
use wells_core::resume_recovery::{claude_projects_root, plan_team_revive_with_recovery};
use wells_core::team_revive::{
    ReviveCandidate, ReviveInputs, ReviveSummary, TeamRevivePlan, member_label, revive_override,
    revive_parent,
};
use wells_core::{
    AgentRegistry, CoreError, RecoveryRecord, SessionRecord, TeamRecord, TeamStore,
    build_revive_spawn_params, scan_records, scan_recovery_records,
};
use wells_protocol::{SessionId, SessionInfo, SessionListParams, SessionRemoveParams};

use super::{
    AppBackendConfig, BackendCommand, BackendEvent, ConnectedSession, Dispatch,
    is_connection_broken, resolve_adapter_executable, spawn_refresh_history, with_shutdown,
};

struct ReviveData {
    team: TeamRecord,
    records: Vec<SessionRecord>,
    recovery: Vec<RecoveryRecord>,
}

enum Halt {
    Shutdown,
    Disconnected,
    Failed(String),
}

struct ReviveRun<'a> {
    config: &'a AppBackendConfig,
    conn: &'a mut ConnectedSession,
    shutdown_rx: &'a mut watch::Receiver<bool>,
    team_id: &'a str,
}

pub(super) async fn handle_revive_team(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    team_id: String,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    let banner = |message: String| {
        let _ = event_tx.send(BackendEvent::Banner(message));
    };
    let data = match load_revive_data(config, &team_id).await {
        Ok(data) => data,
        Err(err) => {
            banner(format!("Revive team failed: {err}"));
            return Dispatch::Done;
        }
    };
    let mut run = ReviveRun {
        config,
        conn,
        shutdown_rx,
        team_id: &team_id,
    };
    let live = match run.list_sessions().await {
        Ok(live) => live,
        Err(halt) => return run.halted(halt, &banner),
    };
    let projects = claude_projects_root(|key| {
        config
            .daemon_env
            .get(key)
            .cloned()
            .or_else(|| std::env::var(key).ok())
    });
    let plan = plan_team_revive_with_recovery(
        &ReviveInputs {
            team: &data.team,
            records: &data.records,
            recovery: &data.recovery,
            live: &live,
        },
        |dir| Path::new(dir).is_dir(),
        projects.as_deref(),
    );
    let mut summary = ReviveSummary::from_plan(&plan);
    if let Err(halt) = run.revive_all(&data.team, &plan, &mut summary).await {
        return run.halted(halt, &banner);
    }
    banner(summary.banner(&data.team.name));
    spawn_refresh_history(config.paths.clone(), event_tx.clone());
    Dispatch::Done
}

async fn load_revive_data(config: &AppBackendConfig, team_id: &str) -> Result<ReviveData, String> {
    let paths = config.paths.clone();
    let lookup = team_id.to_owned();
    let loaded = tokio::task::spawn_blocking(move || {
        let team = TeamStore::open(&paths)?.find_team(&lookup)?;
        let records = scan_records(&paths.state_dir)?.records;
        let recovery = scan_recovery_records(&paths.state_dir)?.records;
        Ok::<ReviveData, CoreError>(ReviveData {
            team,
            records,
            recovery,
        })
    })
    .await;
    match loaded {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(err)) => Err(err.to_string()),
        Err(err) => Err(err.to_string()),
    }
}

impl ReviveRun<'_> {
    fn halted(&self, halt: Halt, banner: &impl Fn(String)) -> Dispatch {
        match halt {
            Halt::Shutdown => Dispatch::Shutdown,
            Halt::Disconnected => Dispatch::Disconnected(Some(BackendCommand::ReviveTeam {
                team_id: self.team_id.to_owned(),
            })),
            Halt::Failed(err) => {
                banner(format!("Revive team failed: {err}"));
                Dispatch::Done
            }
        }
    }

    async fn list_sessions(&mut self) -> Result<Vec<SessionInfo>, Halt> {
        let params = SessionListParams {
            include_exited: true,
        };
        match with_shutdown(self.shutdown_rx, self.conn.rpc_client.session_list(&params)).await {
            Err(()) => Err(Halt::Shutdown),
            Ok(Ok(listed)) => Ok(listed.sessions),
            Ok(Err(err)) if is_connection_broken(&err) => Err(Halt::Disconnected),
            Ok(Err(err)) => Err(Halt::Failed(err.to_string())),
        }
    }

    async fn revive_all(
        &mut self,
        team: &TeamRecord,
        plan: &TeamRevivePlan,
        summary: &mut ReviveSummary,
    ) -> Result<(), Halt> {
        let store = TeamStore::open(&self.config.paths).map_err(|err| {
            summary.failures.push(format!("team store: {err}"));
        });
        let registry = AgentRegistry::load_default();
        let mut remap: HashMap<SessionId, SessionId> = HashMap::new();
        let mut lead = team.lead_session_id.clone();
        for candidate in &plan.revive {
            let parent = revive_parent(candidate, &remap, lead.as_ref());
            let spawned = match self.spawn(team, candidate, parent, &registry).await? {
                Ok(spawned) => spawned,
                Err(message) => {
                    summary.failures.push(message);
                    continue;
                }
            };
            if let Ok(store) = &store
                && let Err(err) =
                    store.replace_member(&team.team_id, &candidate.old_id, spawned.clone(), true)
            {
                summary.failures.push(format!("team update: {err}"));
            }
            if candidate.is_lead {
                lead = Some(spawned.clone());
            }
            remap.insert(candidate.old_id.clone(), spawned);
            summary.started += 1;
        }
        Ok(())
    }

    async fn spawn(
        &mut self,
        team: &TeamRecord,
        candidate: &ReviveCandidate,
        parent: Option<SessionId>,
        registry: &AgentRegistry,
    ) -> Result<Result<SessionId, String>, Halt> {
        let label = member_label(&candidate.record);
        if candidate.remove_exited_entry {
            let params = SessionRemoveParams {
                target: candidate.old_id.to_string(),
                force: false,
            };
            with_shutdown(
                self.shutdown_rx,
                self.conn.rpc_client.session_remove(&params),
            )
            .await
            .map_err(|()| Halt::Shutdown)?
            .ok();
        }
        let overrides = revive_override(team, candidate, parent);
        let mut spec =
            build_revive_spawn_params(&candidate.record, registry, None, None, Some(overrides));
        spec.spawn_params.name = candidate.name.clone();
        let cwd = spec.spawn_params.cwd.clone().unwrap_or_default();
        let login_path = self.config.daemon_env.get("PATH").map(String::as_str);
        if let Err(message) = resolve_adapter_executable(&mut spec.spawn_params, &cwd, login_path) {
            return Ok(Err(format!("{label}: {message}")));
        }
        let result = with_shutdown(
            self.shutdown_rx,
            self.conn.rpc_client.session_spawn(&spec.spawn_params),
        )
        .await
        .map_err(|()| Halt::Shutdown)?;
        match result {
            Ok(spawned) => Ok(Ok(spawned.session.id)),
            Err(err) if is_connection_broken(&err) => Err(Halt::Disconnected),
            Err(err) => Ok(Err(format!("{label}: {err}"))),
        }
    }
}

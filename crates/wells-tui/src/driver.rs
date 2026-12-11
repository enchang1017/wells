//! Headless async daemon controller driving [`DashboardState`] over the `wells` Unix socket.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wells_core::{
    AgentRegistry, CoreError, DaemonClient, HistoryFilter, ReviveTeamOverride, RuntimePaths,
    SessionRecord, TeamStore, build_revive_spawn_params, now_epoch_ms, query_history, read_json,
    record_path, scan_records,
};
use wells_protocol::{
    DaemonEvent, EventsNotification, EventsSubscribeParams, SessionId, SessionKillParams,
    SessionListParams, SessionQuickReplyParams, SessionReadParams, SessionRemoveParams,
    SessionSendParams, SessionSpawnParams, TeamRole, error_code,
};

use crate::state::{Action, DashboardState, GitSummary, timeline_from_record};

/// Default number of trailing VT100 lines fetched for the live terminal preview pane.
pub const DEFAULT_PREVIEW_LINES: usize = 80;

/// Maximum audit timeline entries displayed in the Agent Inspector Panel.
const MAX_INSPECTOR_TIMELINE_ENTRIES: usize = 8;

/// Outcome of awaiting the next daemon event or background inspector update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerUpdate {
    /// A live [`DaemonEvent`] was received and applied to [`DashboardState`].
    DaemonEvent(Box<DaemonEvent>),
    /// The daemon `events.subscribe` stream closed cleanly.
    EventsClosed,
    /// A background inspector update (e.g., git branch/dirty count) arrived and was cached.
    BackgroundUpdated,
}

/// Headless async controller synchronizing [`DashboardState`] with a live `wells-core` daemon.
///
/// Uses one Unix socket connection for RPC commands (`session.list`, `session.read`,
/// `session.send`, `session.quick_reply`, `session.spawn`, `session.kill`, `session.remove`),
/// a dedicated `events.subscribe` connection forwarded through an unbounded channel so
/// [`Self::apply_next_event`] is 100% cancel-safe inside `tokio::select!`, and a background
/// blocking-task channel for non-blocking git status inspection.
pub struct DashboardController {
    paths: RuntimePaths,
    rpc_client: DaemonClient,
    events_rx: mpsc::UnboundedReceiver<Result<Option<EventsNotification>, CoreError>>,
    events_task: JoinHandle<()>,
    git_tx: mpsc::UnboundedSender<(String, GitSummary)>,
    git_rx: mpsc::UnboundedReceiver<(String, GitSummary)>,
    git_in_flight: HashSet<String>,
    state: DashboardState,
    preview_lines: usize,
}

impl DashboardController {
    /// Connects to the daemon at `paths.socket_path` and subscribes to live [`DaemonEvent`]s.
    pub async fn connect(paths: &RuntimePaths) -> Result<Self, CoreError> {
        let rpc_client = DaemonClient::connect(&paths.socket_path).await?;
        let event_client = DaemonClient::connect(&paths.socket_path).await?;
        let mut subscription = event_client
            .events_subscribe(&EventsSubscribeParams { target: None })
            .await?;

        let (tx, rx) = mpsc::unbounded_channel();
        let events_task = tokio::spawn(async move {
            loop {
                match subscription.next_event().await {
                    Ok(Some(notif)) => {
                        if tx.send(Ok(Some(notif))).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Ok(None));
                        break;
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        break;
                    }
                }
            }
        });

        let (git_tx, git_rx) = mpsc::unbounded_channel();
        let registry = AgentRegistry::load_default();
        let mut state =
            DashboardState::with_registry(paths.socket_path.to_string_lossy(), registry);
        state.set_daemon_connected(true);
        state.set_now_ms(now_epoch_ms());

        Ok(Self {
            paths: paths.clone(),
            rpc_client,
            events_rx: rx,
            events_task,
            git_tx,
            git_rx,
            git_in_flight: HashSet::new(),
            state,
            preview_lines: DEFAULT_PREVIEW_LINES,
        })
    }

    /// Returns the runtime paths this controller is connected to.
    pub fn paths(&self) -> &RuntimePaths {
        &self.paths
    }

    /// Returns a shared reference to the current [`DashboardState`].
    pub fn state(&self) -> &DashboardState {
        &self.state
    }

    /// Returns a mutable reference to the current [`DashboardState`].
    pub fn state_mut(&mut self) -> &mut DashboardState {
        &mut self.state
    }

    /// Fetches the complete session list (`include_exited = true`) and refreshes preview & inspector.
    pub async fn sync_initial(&mut self) -> Result<(), CoreError> {
        let listed = self
            .rpc_client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await?;
        self.state.set_now_ms(now_epoch_ms());
        self.state.set_sessions(listed.sessions);
        self.refresh_selected_preview().await?;
        self.refresh_selected_inspector();
        Ok(())
    }

    /// Fetches the rendered VT100 terminal preview for the currently selected session.
    pub async fn refresh_selected_preview(&mut self) -> Result<(), CoreError> {
        let Some(selected_id) = self.state.selected_id().cloned() else {
            return Ok(());
        };

        match self
            .rpc_client
            .session_read(&SessionReadParams {
                target: selected_id.as_str().to_owned(),
                lines: Some(self.preview_lines),
                raw: false,
            })
            .await
        {
            Ok(read) => {
                let line_count = if read.content.is_empty() {
                    0
                } else {
                    read.content.lines().count()
                };
                if self.state.selected_id() == Some(&read.session_id) {
                    self.state.set_preview(
                        read.session_id,
                        read.content,
                        line_count,
                        read.truncated,
                    );
                }
                Ok(())
            }
            Err(CoreError::RpcError(err)) if err.code == error_code::SESSION_NOT_FOUND => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Refreshes the Agent Inspector Panel's persisted audit timeline (best-effort) and schedules
    /// a background git status fetch for the selected session's directory if not already cached.
    pub fn refresh_selected_inspector(&mut self) {
        self.drain_background_updates();

        let Some(selected) = self.state.selected_session().cloned() else {
            return;
        };

        // Best-effort audit timeline load from `<state_dir>/sessions/<id>.json`.
        if let Ok(path) = record_path(&self.paths.state_dir, &selected.id)
            && let Ok(Some(record)) = read_json::<SessionRecord>(&path)
        {
            let timeline = timeline_from_record(&record, MAX_INSPECTOR_TIMELINE_ENTRIES);
            self.state
                .set_selected_timeline(selected.id.clone(), timeline);
        }

        // Schedule off-render-loop git status fetch if uncached and not already in flight.
        let git_dir = DashboardState::effective_git_dir(&selected).to_owned();
        if !git_dir.is_empty()
            && self.state.git_summary_for(&git_dir).is_none()
            && self.git_in_flight.insert(git_dir.clone())
        {
            let tx = self.git_tx.clone();
            tokio::task::spawn_blocking(move || {
                let summary = probe_git_summary(Path::new(&git_dir));
                let _ = tx.send((git_dir, summary));
            });
        }
    }

    /// Awaits the next completed background update (e.g., async git summary fetch).
    ///
    /// Cancel-safe and suitable for direct use inside `tokio::select!`.
    pub async fn recv_background_update(&mut self) -> bool {
        match self.git_rx.recv().await {
            Some((dir, summary)) => {
                self.git_in_flight.remove(&dir);
                self.state.set_git_summary(dir, summary);
                true
            }
            None => false,
        }
    }

    /// Applies any already-completed background git status updates without awaiting.
    pub fn drain_background_updates(&mut self) -> bool {
        let mut updated = false;
        while let Ok((dir, summary)) = self.git_rx.try_recv() {
            self.git_in_flight.remove(&dir);
            self.state.set_git_summary(dir, summary);
            updated = true;
        }
        updated
    }

    /// Awaits and applies the next real-time [`DaemonEvent`] from `events.subscribe`.
    ///
    /// Returns `Ok(None)` when the daemon event stream closes cleanly.
    /// This method is cancel-safe and suitable for direct use inside `tokio::select!`.
    pub async fn apply_next_event(&mut self) -> Result<Option<DaemonEvent>, CoreError> {
        let received = self.events_rx.recv().await;
        self.handle_events_recv(received).await
    }

    /// Awaits either the next real-time [`DaemonEvent`] (when `events_open` is `true`) or the
    /// next background inspector update (e.g., async git summary), applying it to [`DashboardState`].
    ///
    /// Cancel-safe and suitable for direct use as a single arm in `tokio::select!`.
    pub async fn next_update(&mut self, events_open: bool) -> Result<ControllerUpdate, CoreError> {
        enum RawUpdate {
            Event(Box<Option<Result<Option<EventsNotification>, CoreError>>>),
            Git(Option<(String, GitSummary)>),
        }

        let raw = tokio::select! {
            ev = self.events_rx.recv(), if events_open => RawUpdate::Event(Box::new(ev)),
            git = self.git_rx.recv() => RawUpdate::Git(git),
        };

        match raw {
            RawUpdate::Event(received) => match self.handle_events_recv(*received).await? {
                Some(ev) => Ok(ControllerUpdate::DaemonEvent(Box::new(ev))),
                None => Ok(ControllerUpdate::EventsClosed),
            },
            RawUpdate::Git(Some((dir, summary))) => {
                self.git_in_flight.remove(&dir);
                self.state.set_git_summary(dir, summary);
                Ok(ControllerUpdate::BackgroundUpdated)
            }
            RawUpdate::Git(None) => Ok(ControllerUpdate::BackgroundUpdated),
        }
    }

    async fn handle_events_recv(
        &mut self,
        received: Option<Result<Option<EventsNotification>, CoreError>>,
    ) -> Result<Option<DaemonEvent>, CoreError> {
        match received {
            None | Some(Ok(None)) => {
                self.state.set_daemon_connected(false);
                self.state.set_banner("Disconnected from daemon");
                Ok(None)
            }
            Some(Err(err)) => {
                self.state.set_daemon_connected(false);
                Err(err)
            }
            Some(Ok(Some(notif))) => {
                self.state.set_now_ms(now_epoch_ms());
                let prev_selected = self.state.selected_id().cloned();
                if notif.lagged.is_some() {
                    self.sync_initial().await?;
                } else {
                    self.state.apply_event(&notif.event);
                    let affects_selected = self.state.selected_id() != prev_selected.as_ref()
                        || self.state.selected_id() == Some(notif.event.session_id());
                    if affects_selected {
                        let _ = self.refresh_selected_preview().await;
                        self.refresh_selected_inspector();
                    }
                }
                Ok(Some(notif.event))
            }
        }
    }

    /// Drains any buffered event notifications without awaiting (used right before full resync).
    pub fn drain_pending_events(&mut self) {
        while self.events_rx.try_recv().is_ok() {}
    }

    /// Executes a side-effecting [`Action`] against the live daemon or local stores.
    ///
    /// Returns `Ok(true)` if the dashboard should exit, or `Ok(false)` to continue running.
    /// [`Action::Attach`] is a no-op here because terminal handoff is orchestrated by `app::run_dashboard`.
    pub async fn execute_action(&mut self, action: Action) -> Result<bool, CoreError> {
        match action {
            Action::None | Action::Attach(_) => Ok(false),
            Action::Quit => Ok(true),
            Action::Refresh => {
                self.sync_initial().await?;
                self.state.set_banner("Refreshed sessions");
                Ok(false)
            }
            Action::SendReply { target, text } => {
                self.rpc_client
                    .session_send(&SessionSendParams {
                        target: target.as_str().to_owned(),
                        text: Some(text),
                        no_enter: false,
                        keys: Vec::new(),
                    })
                    .await?;
                self.state.set_banner(format!("Sent reply to {target}"));
                let _ = self.refresh_selected_preview().await;
                self.refresh_selected_inspector();
                Ok(false)
            }
            Action::QuickReply { target, text } => {
                let prev_status = self
                    .state
                    .session_by_id(&target)
                    .map(|s| s.status.clone())
                    .unwrap_or_default();
                let target_name = self
                    .state
                    .session_by_id(&target)
                    .and_then(|s| s.name.clone());
                let replied = self
                    .rpc_client
                    .quick_reply(SessionQuickReplyParams {
                        target: target.as_str().to_owned(),
                        text: text.clone(),
                        no_enter: false,
                    })
                    .await?;
                self.state.apply_event(&DaemonEvent::SessionStatusChanged {
                    session_id: replied.session_id.clone(),
                    name: target_name.clone(),
                    previous: prev_status,
                    current: replied.status.clone(),
                    timestamp_ms: replied.status.updated_at_ms,
                });
                let label = target_name.unwrap_or_else(|| replied.session_id.to_string());
                self.state.set_banner(format!(
                    "Quick reply sent to {label} (state: {})",
                    replied.status.state
                ));
                let _ = self.refresh_selected_preview().await;
                self.refresh_selected_inspector();
                Ok(false)
            }
            Action::SpawnSession { name, command } => {
                let cwd = std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned());
                let spawned = self
                    .rpc_client
                    .session_spawn(&SessionSpawnParams {
                        name,
                        command,
                        cwd,
                        env: BTreeMap::new(),
                        cols: None,
                        rows: None,
                        ..Default::default()
                    })
                    .await?;
                let id = spawned.session.id.clone();
                self.state.apply_event(&DaemonEvent::SessionSpawned {
                    session: spawned.session,
                    timestamp_ms: 0,
                });
                self.state.select_by_id(&id);
                self.state.set_banner(format!("Spawned session {id}"));
                let _ = self.refresh_selected_preview().await;
                self.refresh_selected_inspector();
                Ok(false)
            }
            Action::KillSession(target) => {
                let killed = self
                    .rpc_client
                    .session_kill(&SessionKillParams {
                        target: target.as_str().to_owned(),
                        grace_ms: None,
                        force: false,
                    })
                    .await?;
                let session_id = killed.session.id.clone();
                let (exit_code, signal, exited_at_ms) = match &killed.session.process {
                    wells_protocol::ProcessState::Exited {
                        exit_code,
                        signal,
                        exited_at_ms,
                    } => (*exit_code, signal.clone(), *exited_at_ms),
                    _ => (None, None, 0),
                };
                self.state.apply_event(&DaemonEvent::SessionExited {
                    session_id: session_id.clone(),
                    name: killed.session.name.clone(),
                    exit_code,
                    signal,
                    timestamp_ms: exited_at_ms,
                });
                self.state
                    .set_banner(format!("Terminated session {session_id}"));
                let _ = self.refresh_selected_preview().await;
                self.refresh_selected_inspector();
                Ok(false)
            }
            Action::RemoveSession { target, force } => {
                let removed = self
                    .rpc_client
                    .session_remove(&SessionRemoveParams {
                        target: target.as_str().to_owned(),
                        force,
                    })
                    .await?;
                self.state.apply_event(&DaemonEvent::SessionRemoved {
                    session_id: removed.session_id.clone(),
                    name: None,
                    timestamp_ms: 0,
                });
                self.state
                    .set_banner(format!("Removed session {}", removed.session_id));
                let _ = self.refresh_selected_preview().await;
                self.refresh_selected_inspector();
                Ok(false)
            }
            Action::LoadHistory => {
                let sessions = query_history(&self.paths.state_dir, &HistoryFilter::default())
                    .unwrap_or_default();
                let teams = TeamStore::open(&self.paths)
                    .and_then(|store| store.list_teams(true))
                    .unwrap_or_default();
                self.state.set_history_data(sessions, teams);
                Ok(false)
            }
            Action::ReviveSession(session_id) => {
                self.revive_session(&session_id).await?;
                Ok(false)
            }
            Action::ReviveTeam(team_id) => {
                self.revive_team(&team_id).await?;
                Ok(false)
            }
        }
    }

    async fn revive_session(&mut self, session_id: &SessionId) -> Result<(), CoreError> {
        let record = self.load_history_record(session_id)?;
        let spec = build_revive_spawn_params(&record, self.state.registry(), None, None, None);

        // If an exited entry for the original ID lingers in the daemon, remove it first so the
        // revived session can reclaim its original name cleanly.
        if let Ok(list) = self
            .rpc_client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await
            && let Some(exited) = list
                .sessions
                .iter()
                .find(|s| s.id == record.id && s.process.is_exited())
        {
            let _ = self
                .rpc_client
                .session_remove(&SessionRemoveParams {
                    target: exited.id.to_string(),
                    force: false,
                })
                .await;
            self.state.apply_event(&DaemonEvent::SessionRemoved {
                session_id: exited.id.clone(),
                name: exited.name.clone(),
                timestamp_ms: 0,
            });
        }

        let spawned = self.rpc_client.session_spawn(&spec.spawn_params).await?;
        let new_id = spawned.session.id.clone();

        if let Some(ref tid) = record.meta.team_id
            && let Ok(store) = TeamStore::open(&self.paths)
            && store.load(tid).ok().flatten().is_some()
        {
            let _ = store.replace_member(tid, &record.id, new_id.clone(), true);
        }

        let display = spawned
            .session
            .name
            .clone()
            .unwrap_or_else(|| new_id.to_string());
        self.state.apply_event(&DaemonEvent::SessionSpawned {
            session: spawned.session,
            timestamp_ms: now_epoch_ms(),
        });
        self.state.select_by_id(&new_id);
        let mode = if spec.used_native_hash {
            "native hash"
        } else {
            "command fallback"
        };
        self.state
            .set_banner(format!("Revived {display} ({new_id}) [{mode}]"));
        let _ = self.refresh_selected_preview().await;
        self.refresh_selected_inspector();
        Ok(())
    }

    async fn revive_team(&mut self, team_id: &str) -> Result<(), CoreError> {
        let store = TeamStore::open(&self.paths)?;
        let team = store
            .load(team_id)?
            .ok_or_else(|| CoreError::TeamNotFound {
                target: team_id.to_owned(),
            })?;

        let scan = scan_records(&self.paths.state_dir)?;
        let record_by_id: HashMap<&SessionId, &SessionRecord> =
            scan.records.iter().map(|r| (&r.id, r)).collect();

        let live_list = self
            .rpc_client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await?;
        let live_by_id: HashMap<SessionId, wells_protocol::SessionInfo> = live_list
            .sessions
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();

        // Order lead first, then all remaining unique members.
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

        let mut effective_lead_id: Option<SessionId> = team
            .lead_session_id
            .as_ref()
            .filter(|id| live_by_id.get(*id).is_some_and(|s| s.process.is_running()))
            .cloned();
        let mut id_remap: HashMap<SessionId, SessionId> = HashMap::new();
        let mut revived_ids: Vec<SessionId> = Vec::new();
        let mut skipped_running = 0usize;

        for (old_id, is_lead) in ordered_members {
            if live_by_id
                .get(&old_id)
                .is_some_and(|live| live.process.is_running())
            {
                skipped_running += 1;
                continue;
            }
            let Some(record) = record_by_id.get(&old_id).copied() else {
                continue;
            };

            if live_by_id
                .get(&old_id)
                .is_some_and(|exited| exited.process.is_exited())
            {
                let _ = self
                    .rpc_client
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
                self.state.registry(),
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

            let spawned = self
                .rpc_client
                .session_spawn(&spec.spawn_params)
                .await?
                .session;
            store.replace_member(&team.team_id, &old_id, spawned.id.clone(), is_lead)?;

            if is_lead {
                effective_lead_id = Some(spawned.id.clone());
            }
            id_remap.insert(old_id, spawned.id.clone());
            revived_ids.push(spawned.id);
        }

        self.sync_initial().await?;
        if let Some(focus_id) = effective_lead_id.or_else(|| revived_ids.first().cloned()) {
            self.state.select_by_id(&focus_id);
            let _ = self.refresh_selected_preview().await;
            self.refresh_selected_inspector();
        }
        self.state.set_banner(format!(
            "Revived team {} ({} started, {} already running)",
            team.name,
            revived_ids.len(),
            skipped_running
        ));
        Ok(())
    }

    fn load_history_record(&self, session_id: &SessionId) -> Result<SessionRecord, CoreError> {
        if let Some(rec) = self
            .state
            .history_sessions()
            .iter()
            .find(|r| &r.id == session_id)
        {
            return Ok(rec.clone());
        }
        let path = record_path(&self.paths.state_dir, session_id)?;
        if let Some(rec) = read_json::<SessionRecord>(&path)? {
            return Ok(rec);
        }
        Err(CoreError::RpcError(
            wells_protocol::JsonRpcError::session_not_found(session_id.as_str()),
        ))
    }
}

impl Drop for DashboardController {
    fn drop(&mut self) {
        self.events_task.abort();
    }
}

/// Runs best-effort git branch and dirty-count checks in `dir` off the UI render loop.
fn probe_git_summary(dir: &Path) -> GitSummary {
    if !dir.is_dir() {
        return GitSummary {
            branch: None,
            dirty_count: 0,
            is_repo: false,
        };
    }

    let branch_out = match git_command(dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
    {
        Ok(out) if out.status.success() => out,
        _ => {
            return GitSummary {
                branch: None,
                dirty_count: 0,
                is_repo: false,
            };
        }
    };

    let branch = String::from_utf8_lossy(&branch_out.stdout)
        .trim()
        .to_owned();
    let dirty_count = git_command(dir)
        .args(["status", "--short"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        })
        .unwrap_or(0);

    GitSummary {
        branch: (!branch.is_empty()).then_some(branch),
        dirty_count,
        is_repo: true,
    }
}

fn git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(var);
    }
    cmd.arg("-C").arg(cwd);
    cmd
}

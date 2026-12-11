//! Headless async daemon controller driving [`DashboardState`] over the `wells` Unix socket.

use std::collections::BTreeMap;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wells_core::{CoreError, DaemonClient, RuntimePaths};
use wells_protocol::{
    DaemonEvent, EventsNotification, EventsSubscribeParams, SessionKillParams, SessionListParams,
    SessionReadParams, SessionRemoveParams, SessionSendParams, SessionSpawnParams, error_code,
};

use crate::state::{Action, DashboardState};

/// Default number of trailing VT100 lines fetched for the live terminal preview pane.
pub const DEFAULT_PREVIEW_LINES: usize = 80;

/// Headless async controller synchronizing [`DashboardState`] with a live `wells-core` daemon.
///
/// Uses one Unix socket connection for RPC commands (`session.list`, `session.read`,
/// `session.send`, `session.spawn`, `session.kill`, `session.remove`) and a dedicated
/// `events.subscribe` connection forwarded through an unbounded channel so
/// [`Self::apply_next_event`] is 100% cancel-safe inside `tokio::select!`.
pub struct DashboardController {
    paths: RuntimePaths,
    rpc_client: DaemonClient,
    events_rx: mpsc::UnboundedReceiver<Result<Option<EventsNotification>, CoreError>>,
    events_task: JoinHandle<()>,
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

        let mut state = DashboardState::new(paths.socket_path.to_string_lossy());
        state.set_daemon_connected(true);

        Ok(Self {
            paths: paths.clone(),
            rpc_client,
            events_rx: rx,
            events_task,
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

    /// Fetches the complete session list (`include_exited = true`) and refreshes the preview pane.
    pub async fn sync_initial(&mut self) -> Result<(), CoreError> {
        let listed = self
            .rpc_client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await?;
        self.state.set_sessions(listed.sessions);
        self.refresh_selected_preview().await?;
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

    /// Awaits and applies the next real-time [`DaemonEvent`] from `events.subscribe`.
    ///
    /// Returns `Ok(None)` when the daemon event stream closes cleanly.
    /// This method is cancel-safe and suitable for direct use inside `tokio::select!`.
    pub async fn apply_next_event(&mut self) -> Result<Option<DaemonEvent>, CoreError> {
        match self.events_rx.recv().await {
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
                let prev_selected = self.state.selected_id().cloned();
                if notif.lagged.is_some() {
                    self.sync_initial().await?;
                } else {
                    self.state.apply_event(&notif.event);
                    let affects_selected = self.state.selected_id() != prev_selected.as_ref()
                        || self.state.selected_id() == Some(notif.event.session_id());
                    if affects_selected {
                        let _ = self.refresh_selected_preview().await;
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

    /// Executes a side-effecting [`Action`] against the live daemon.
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
                Ok(false)
            }
        }
    }
}

impl Drop for DashboardController {
    fn drop(&mut self) {
        self.events_task.abort();
    }
}

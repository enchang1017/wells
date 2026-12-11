//! Dedicated Tokio async bridge between `wells-app` and `wells-core` over Unix Domain Socket.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use wells_core::{AttachEvent, AttachWriter, CoreError, DaemonClient, RuntimePaths};
use wells_protocol::{
    DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, EventsNotification, EventsSubscribeParams,
    SessionAttachParams, SessionId, SessionInfo, SessionKillParams, SessionListParams,
    SessionRemoveParams, SessionSendParams, SessionSpawnParams,
};

use crate::launch::{AutostartGate, daemon_launch_env, resolve_spawn_cwd};

/// Environment variable overriding the `wells` CLI binary path used for daemon auto-start.
pub const ENV_WELLS_BIN: &str = "WELLS_BIN";

/// Default delay between daemon reconnect attempts after a disconnect.
pub const DEFAULT_RECONNECT_INTERVAL: Duration = Duration::from_millis(200);

/// How long `Drop` waits for the worker before detaching it.
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Stream-error reattach attempts per pane before the UI is told attach failed.
const REATTACH_BUDGET: u8 = 3;

/// Commands sent from the GPUI main thread (or tests) to [`AppBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendCommand {
    /// Re-fetch `session.list(include_exited: true)`.
    Refresh,
    /// Spawn a new managed PTY session in `wells-core`.
    Spawn {
        /// Optional human-readable unique session name.
        name: Option<String>,
        /// Command argv (`empty` lets the daemon default to `$SHELL`).
        command: Vec<String>,
        /// Initial width in columns. `0` falls back to [`DEFAULT_COLS`].
        cols: u16,
        /// Initial height in rows. `0` falls back to [`DEFAULT_ROWS`].
        rows: u16,
    },
    /// Send quick-reply text (with trailing Enter) to `target` via `session.send`.
    SendText {
        /// Target session ID or name.
        target: String,
        /// Reply text to write.
        text: String,
    },
    /// Forward raw terminal keystroke bytes to an attached pane via `session.input`.
    SendRawInput {
        /// Pane index (`0` or `1`).
        pane: usize,
        /// Raw bytes encoded for PTY stdin.
        bytes: Vec<u8>,
    },
    /// Notify the daemon of updated terminal dimensions for an attached pane.
    Resize {
        /// Pane index (`0` or `1`).
        pane: usize,
        /// New width in columns.
        cols: u16,
        /// New height in rows.
        rows: u16,
    },
    /// Attach `pane` (`0` or `1`) to `target` for live streaming terminal I/O.
    AttachPane {
        /// Pane index (`0` or `1`).
        pane: usize,
        /// Session ID, name, or unique prefix.
        target: String,
    },
    /// Detach `pane` (`0` or `1`) from its currently attached session.
    DetachPane {
        /// Pane index (`0` or `1`).
        pane: usize,
    },
    /// Terminate a running session via `session.kill`.
    Kill {
        /// Target session ID or name.
        target: String,
    },
    /// Remove a session from the daemon registry via `session.remove`.
    Remove {
        /// Target session ID or name.
        target: String,
        /// Whether to force-kill if still running.
        force: bool,
    },
    /// Cleanly stop the client worker thread (never stops the daemon or any sessions).
    Shutdown,
}

/// Events pushed from [`AppBackend`] to the GPUI view (or tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendEvent {
    /// Daemon Unix socket connection state changed.
    Connected(bool),
    /// Full session list snapshot from `session.list`.
    SessionsReplaced(Vec<SessionInfo>),
    /// Incremental live event from `events.subscribe`.
    DaemonEvent(Box<DaemonEvent>),
    /// Initial ANSI-formatted terminal snapshot received after `session.attach`.
    PaneSnapshot {
        /// Target pane index (`0` or `1`).
        pane: usize,
        /// Attached session ID.
        session_id: SessionId,
        /// Raw ANSI snapshot bytes for `TerminalGrid::feed`.
        bytes: Vec<u8>,
    },
    /// Live raw PTY output chunk for an attached pane.
    PaneOutput {
        /// Target pane index (`0` or `1`).
        pane: usize,
        /// Attached session ID.
        session_id: SessionId,
        /// Raw PTY output bytes for `TerminalGrid::feed`.
        bytes: Vec<u8>,
    },
    /// Attached pane stream closed (session exited or detached).
    PaneDetached {
        /// Target pane index (`0` or `1`).
        pane: usize,
        /// Detached session ID.
        session_id: SessionId,
    },
    /// `session.attach` failed. A previously live pane was left in place.
    AttachFailed {
        /// Target pane index (`0` or `1`).
        pane: usize,
        /// Target that failed to attach.
        target: String,
        /// Human-readable failure.
        message: String,
    },
    /// Informational or error status message for the UI status bar.
    Banner(String),
}

/// Configuration for [`AppBackend::start_with_config`].
#[derive(Debug, Clone)]
pub struct AppBackendConfig {
    /// Target `wells-core` Unix socket and runtime directories.
    pub paths: RuntimePaths,
    /// Attempt to auto-start `wells-core` on initial connection if not already running.
    pub autostart_daemon: bool,
    /// Delay between reconnect attempts while disconnected.
    pub reconnect_interval: Duration,
    /// Environment overlay passed to a daemon this process spawns. Empty inherits the parent.
    pub daemon_env: BTreeMap<String, String>,
}

impl AppBackendConfig {
    /// Default desktop configuration: auto-starts the daemon on initial launch if absent.
    pub fn new(paths: RuntimePaths) -> Self {
        Self {
            paths,
            autostart_daemon: true,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
            daemon_env: daemon_launch_env(),
        }
    }
}

/// Resolves the `wells` CLI executable path used to auto-start `wells-core`.
pub fn resolve_wells_cli_binary() -> PathBuf {
    resolve_wells_cli_binary_with(
        std::env::current_exe().ok(),
        std::env::var(ENV_WELLS_BIN).ok(),
    )
}

fn resolve_wells_cli_binary_with(
    current_exe: Option<PathBuf>,
    env_override: Option<String>,
) -> PathBuf {
    if let Some(exe) = current_exe
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("wells");
        if sibling.is_file() {
            return sibling;
        }
    }

    if let Some(env_bin) = env_override {
        let trimmed = env_bin.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    PathBuf::from("wells")
}

/// Dedicated Tokio background client bridging GPUI with `wells-core`.
///
/// Dropping [`AppBackend`] closes client sockets and stops the local worker thread.
/// It does not call `server.shutdown` or `session.kill`.
pub struct AppBackend {
    paths: RuntimePaths,
    cmd_tx: tokio_mpsc::UnboundedSender<BackendCommand>,
    event_rx: std_mpsc::Receiver<BackendEvent>,
    shutdown_tx: watch::Sender<bool>,
    worker: Option<ThreadJoinHandle<()>>,
}

impl AppBackend {
    /// Starts the background daemon bridge using default settings (`autostart_daemon = true`).
    pub fn start(paths: RuntimePaths) -> Self {
        Self::start_with_config(AppBackendConfig::new(paths))
    }

    /// Starts the background daemon bridge with explicit [`AppBackendConfig`].
    pub fn start_with_config(config: AppBackendConfig) -> Self {
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = std_mpsc::channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let paths = config.paths.clone();

        let worker = thread::Builder::new()
            .name("wells-app-backend".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to create wells-app Tokio runtime");
                runtime.block_on(run_backend_loop(config, cmd_rx, event_tx, shutdown_rx));
            })
            .expect("failed to spawn wells-app-backend thread");

        Self {
            paths,
            cmd_tx,
            event_rx,
            shutdown_tx,
            worker: Some(worker),
        }
    }

    /// Returns the resolved [`RuntimePaths`] targeted by this backend.
    pub fn paths(&self) -> &RuntimePaths {
        &self.paths
    }

    /// Enqueues a [`BackendCommand`] for asynchronous execution.
    pub fn send(&self, cmd: BackendCommand) -> bool {
        self.cmd_tx.send(cmd).is_ok()
    }

    /// Non-blocking poll for the next [`BackendEvent`] (used by GPUI's event loop).
    pub fn try_recv(&self) -> Option<BackendEvent> {
        self.event_rx.try_recv().ok()
    }

    /// Blocking wait with timeout for the next [`BackendEvent`] (useful in integration tests).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<BackendEvent> {
        self.event_rx.recv_timeout(timeout).ok()
    }
}

impl Drop for AppBackend {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.cmd_tx.send(BackendCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let (done_tx, done_rx) = std_mpsc::channel();
            let _ = thread::Builder::new()
                .name("wells-app-backend-join".to_owned())
                .spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                });
            let _ = done_rx.recv_timeout(DROP_JOIN_TIMEOUT);
        }
    }
}

struct ActivePane {
    generation: u64,
    session_id: SessionId,
    writer: AttachWriter,
    reader_task: JoinHandle<()>,
}

enum PaneStreamMsg {
    Snapshot {
        pane: usize,
        generation: u64,
        session_id: SessionId,
        bytes: Vec<u8>,
    },
    Output {
        pane: usize,
        generation: u64,
        session_id: SessionId,
        bytes: Vec<u8>,
    },
    Closed {
        pane: usize,
        generation: u64,
        session_id: SessionId,
        error: bool,
    },
}

struct ConnectedSession {
    rpc_client: DaemonClient,
    events_rx: tokio_mpsc::UnboundedReceiver<Result<Option<EventsNotification>, CoreError>>,
    events_task: JoinHandle<()>,
}

impl ConnectedSession {
    fn shutdown(self) {
        self.events_task.abort();
        drop(self.rpc_client);
    }
}

enum Dispatch {
    Done,
    Disconnected(Option<BackendCommand>),
    Shutdown,
}

async fn run_backend_loop(
    config: AppBackendConfig,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<BackendCommand>,
    event_tx: std_mpsc::Sender<BackendEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut desired_panes: [Option<String>; 2] = [None, None];
    let mut pane_sizes: [(u16, u16); 2] =
        [(DEFAULT_COLS, DEFAULT_ROWS), (DEFAULT_COLS, DEFAULT_ROWS)];
    let mut active_panes: [Option<ActivePane>; 2] = [None, None];
    let mut reattach_budget = [REATTACH_BUDGET, REATTACH_BUDGET];
    let mut next_gen: u64 = 1;
    let (pane_tx, mut pane_rx) = tokio_mpsc::unbounded_channel::<PaneStreamMsg>();
    let mut autostart = AutostartGate::default();
    let mut saw_daemon = false;
    let mut queued: VecDeque<BackendCommand> = VecDeque::new();

    loop {
        if shutdown_requested(&shutdown_rx) {
            break;
        }

        let conn = match with_shutdown(&mut shutdown_rx, connect_daemon(&config.paths)).await {
            Err(()) => break,
            Ok(Ok(conn)) => conn,
            Ok(Err(CoreError::DaemonNotRunning { .. }))
                if config.autostart_daemon && !saw_daemon =>
            {
                let wells_bin = resolve_wells_cli_binary();
                if !autostart.should_attempt(&wells_bin) {
                    if !wait_offline(
                        config.reconnect_interval,
                        &mut cmd_rx,
                        &mut shutdown_rx,
                        &mut desired_panes,
                        &mut pane_sizes,
                        &mut queued,
                    )
                    .await
                    {
                        break;
                    }
                    continue;
                }
                match with_shutdown(
                    &mut shutdown_rx,
                    wells_core::ensure_running_with_env(
                        &wells_bin,
                        &config.paths,
                        Some(&config.paths.socket_path),
                        true,
                        &config.daemon_env,
                    ),
                )
                .await
                {
                    Err(()) => break,
                    Ok(Ok(_)) => {
                        match with_shutdown(&mut shutdown_rx, connect_daemon(&config.paths)).await {
                            Err(()) => break,
                            Ok(Ok(conn)) => conn,
                            Ok(Err(err)) => {
                                let _ = event_tx.send(BackendEvent::Banner(format!(
                                    "Waiting for daemon: {err}"
                                )));
                                if !wait_offline(
                                    config.reconnect_interval,
                                    &mut cmd_rx,
                                    &mut shutdown_rx,
                                    &mut desired_panes,
                                    &mut pane_sizes,
                                    &mut queued,
                                )
                                .await
                                {
                                    break;
                                }
                                continue;
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        let _ = event_tx.send(BackendEvent::Banner(format!(
                            "Daemon auto-start unavailable ({}): {err}",
                            wells_bin.display()
                        )));
                        if !wait_offline(
                            config.reconnect_interval,
                            &mut cmd_rx,
                            &mut shutdown_rx,
                            &mut desired_panes,
                            &mut pane_sizes,
                            &mut queued,
                        )
                        .await
                        {
                            break;
                        }
                        continue;
                    }
                }
            }
            Ok(Err(_)) => {
                if !wait_offline(
                    config.reconnect_interval,
                    &mut cmd_rx,
                    &mut shutdown_rx,
                    &mut desired_panes,
                    &mut pane_sizes,
                    &mut queued,
                )
                .await
                {
                    break;
                }
                continue;
            }
        };

        saw_daemon = true;
        let _ = event_tx.send(BackendEvent::Connected(true));
        let mut conn = conn;

        match with_shutdown(
            &mut shutdown_rx,
            conn.rpc_client.session_list(&SessionListParams {
                include_exited: true,
            }),
        )
        .await
        {
            Err(()) => break,
            Ok(Ok(listed)) => {
                let _ = event_tx.send(BackendEvent::SessionsReplaced(listed.sessions));
            }
            Ok(Err(err)) => {
                let _ = event_tx.send(BackendEvent::Banner(format!("session.list failed: {err}")));
                teardown_all_panes(&mut active_panes);
                conn.shutdown();
                let _ = event_tx.send(BackendEvent::Connected(false));
                if !wait_offline(
                    config.reconnect_interval,
                    &mut cmd_rx,
                    &mut shutdown_rx,
                    &mut desired_panes,
                    &mut pane_sizes,
                    &mut queued,
                )
                .await
                {
                    break;
                }
                continue;
            }
        }

        if replay_queued(
            &config,
            &event_tx,
            &mut conn,
            &mut desired_panes,
            &mut pane_sizes,
            &mut active_panes,
            &mut reattach_budget,
            &mut next_gen,
            &pane_tx,
            &mut shutdown_rx,
            &mut queued,
        )
        .await
        {
            teardown_all_panes(&mut active_panes);
            conn.shutdown();
            break;
        }

        if !queued.is_empty() {
            teardown_all_panes(&mut active_panes);
            conn.shutdown();
            let _ = event_tx.send(BackendEvent::Connected(false));
            if !wait_offline(
                config.reconnect_interval,
                &mut cmd_rx,
                &mut shutdown_rx,
                &mut desired_panes,
                &mut pane_sizes,
                &mut queued,
            )
            .await
            {
                break;
            }
            continue;
        }

        if !reattach_desired(
            &config,
            &event_tx,
            &mut desired_panes,
            &pane_sizes,
            &mut active_panes,
            &mut reattach_budget,
            &mut next_gen,
            &pane_tx,
            &mut shutdown_rx,
        )
        .await
        {
            teardown_all_panes(&mut active_panes);
            conn.shutdown();
            let _ = event_tx.send(BackendEvent::Connected(false));
            if !wait_offline(
                config.reconnect_interval,
                &mut cmd_rx,
                &mut shutdown_rx,
                &mut desired_panes,
                &mut pane_sizes,
                &mut queued,
            )
            .await
            {
                break;
            }
            continue;
        }

        let mut stop_worker = false;
        let mut disconnected = false;
        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        stop_worker = true;
                        break;
                    }
                }
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        stop_worker = true;
                        break;
                    };
                    match dispatch_command(
                        cmd,
                        &config,
                        &event_tx,
                        &mut conn,
                        &mut desired_panes,
                        &mut pane_sizes,
                        &mut active_panes,
                        &mut reattach_budget,
                        &mut next_gen,
                        &pane_tx,
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        Dispatch::Done => {}
                        Dispatch::Shutdown => {
                            stop_worker = true;
                            break;
                        }
                        Dispatch::Disconnected(retry) => {
                            if let Some(retry) = retry {
                                queued.push_front(retry);
                            }
                            disconnected = true;
                            break;
                        }
                    }
                }
                ev = conn.events_rx.recv() => {
                    match ev {
                        Some(Ok(Some(notif))) => {
                            if notif.lagged.is_some() {
                                match with_shutdown(
                                    &mut shutdown_rx,
                                    conn.rpc_client.session_list(&SessionListParams {
                                        include_exited: true,
                                    }),
                                )
                                .await
                                {
                                    Err(()) => {
                                        stop_worker = true;
                                        break;
                                    }
                                    Ok(Ok(listed)) => {
                                        let _ = event_tx.send(BackendEvent::SessionsReplaced(
                                            listed.sessions,
                                        ));
                                    }
                                    Ok(Err(err)) => {
                                        let _ = event_tx.send(BackendEvent::Banner(format!(
                                            "session.list failed after event lag: {err}"
                                        )));
                                        disconnected = true;
                                        break;
                                    }
                                }
                            } else {
                                let _ =
                                    event_tx.send(BackendEvent::DaemonEvent(Box::new(notif.event)));
                            }
                        }
                        None | Some(Ok(None)) | Some(Err(_)) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                pane_msg = pane_rx.recv() => {
                    let Some(pane_msg) = pane_msg else {
                        continue;
                    };
                    match handle_pane_msg(
                        pane_msg,
                        &config,
                        &event_tx,
                        &mut desired_panes,
                        &pane_sizes,
                        &mut active_panes,
                        &mut reattach_budget,
                        &mut next_gen,
                        &pane_tx,
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        Dispatch::Done => {}
                        Dispatch::Shutdown => {
                            stop_worker = true;
                            break;
                        }
                        Dispatch::Disconnected(_) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
            }
        }

        teardown_all_panes(&mut active_panes);
        conn.shutdown();
        if stop_worker {
            break;
        }
        let _ = event_tx.send(BackendEvent::Connected(false));
        if !disconnected {
            break;
        }
        if !wait_offline(
            config.reconnect_interval,
            &mut cmd_rx,
            &mut shutdown_rx,
            &mut desired_panes,
            &mut pane_sizes,
            &mut queued,
        )
        .await
        {
            break;
        }
    }

    teardown_all_panes(&mut active_panes);
}

#[allow(clippy::too_many_arguments)]
async fn replay_queued(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &mut [(u16, u16); 2],
    active_panes: &mut [Option<ActivePane>; 2],
    reattach_budget: &mut [u8; 2],
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
    queued: &mut VecDeque<BackendCommand>,
) -> bool {
    while let Some(cmd) = queued.pop_front() {
        match dispatch_command(
            cmd,
            config,
            event_tx,
            conn,
            desired_panes,
            pane_sizes,
            active_panes,
            reattach_budget,
            next_gen,
            pane_tx,
            shutdown_rx,
        )
        .await
        {
            Dispatch::Done => {}
            Dispatch::Shutdown => return true,
            Dispatch::Disconnected(retry) => {
                if let Some(retry) = retry {
                    queued.push_front(retry);
                }
                return false;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
async fn reattach_desired(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &[(u16, u16); 2],
    active_panes: &mut [Option<ActivePane>; 2],
    reattach_budget: &mut [u8; 2],
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    for pane in 0..2 {
        let Some(target) = desired_panes[pane].clone() else {
            continue;
        };
        let (cols, rows) = pane_sizes[pane];
        match with_shutdown(
            shutdown_rx,
            attach_pane(
                &config.paths,
                pane,
                &target,
                cols,
                rows,
                next_gen,
                active_panes,
                pane_tx,
            ),
        )
        .await
        {
            Err(()) => return false,
            Ok(Ok(())) => {
                reattach_budget[pane] = REATTACH_BUDGET;
            }
            Ok(Err(err)) if is_connection_broken(&err) => return false,
            Ok(Err(err)) => {
                let _ = event_tx.send(BackendEvent::AttachFailed {
                    pane,
                    target,
                    message: format!("Attach failed: {err}"),
                });
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_command(
    cmd: BackendCommand,
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &mut [(u16, u16); 2],
    active_panes: &mut [Option<ActivePane>; 2],
    reattach_budget: &mut [u8; 2],
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    match cmd {
        BackendCommand::Shutdown => Dispatch::Shutdown,
        BackendCommand::Refresh => rpc_or_retry(
            BackendCommand::Refresh,
            with_shutdown(
                shutdown_rx,
                conn.rpc_client.session_list(&SessionListParams {
                    include_exited: true,
                }),
            )
            .await,
            event_tx,
            |listed| BackendEvent::SessionsReplaced(listed.sessions),
            "Refresh failed",
        ),
        BackendCommand::Spawn {
            name,
            command,
            cols,
            rows,
        } => {
            let cols = if cols == 0 { DEFAULT_COLS } else { cols };
            let rows = if rows == 0 { DEFAULT_ROWS } else { rows };
            let retry = BackendCommand::Spawn {
                name: name.clone(),
                command: command.clone(),
                cols,
                rows,
            };
            let cwd = spawn_cwd_string();
            rpc_or_retry(
                retry,
                with_shutdown(
                    shutdown_rx,
                    conn.rpc_client.session_spawn(&SessionSpawnParams {
                        name,
                        command,
                        cwd,
                        env: BTreeMap::new(),
                        cols: Some(cols),
                        rows: Some(rows),
                        ..Default::default()
                    }),
                )
                .await,
                event_tx,
                |spawned| {
                    let label = spawned
                        .session
                        .name
                        .clone()
                        .unwrap_or_else(|| spawned.session.id.to_string());
                    BackendEvent::Banner(format!("Spawned {label}"))
                },
                "Spawn failed",
            )
        }
        BackendCommand::SendText { target, text } => {
            let retry = BackendCommand::SendText {
                target: target.clone(),
                text: text.clone(),
            };
            let label = target.clone();
            rpc_or_retry(
                retry,
                with_shutdown(
                    shutdown_rx,
                    conn.rpc_client.session_send(&SessionSendParams {
                        target,
                        text: Some(text),
                        no_enter: false,
                        keys: Vec::new(),
                    }),
                )
                .await,
                event_tx,
                move |_| BackendEvent::Banner(format!("Sent reply to {label}")),
                "Send failed",
            )
        }
        BackendCommand::SendRawInput { pane, bytes } => {
            if pane >= 2 || bytes.is_empty() {
                return Dispatch::Done;
            }
            let Some(active) = active_panes[pane].as_mut() else {
                return Dispatch::Done;
            };
            match with_shutdown(shutdown_rx, active.writer.send_input(&bytes)).await {
                Err(()) => Dispatch::Shutdown,
                Ok(Ok(())) => Dispatch::Done,
                Ok(Err(err)) if is_connection_broken(&err) => Dispatch::Disconnected(None),
                Ok(Err(err)) => {
                    let _ = event_tx.send(BackendEvent::Banner(format!(
                        "Terminal input failed: {err}"
                    )));
                    Dispatch::Done
                }
            }
        }
        BackendCommand::Resize { pane, cols, rows } => {
            if pane >= 2 || cols == 0 || rows == 0 {
                return Dispatch::Done;
            }
            pane_sizes[pane] = (cols, rows);
            let Some(active) = active_panes[pane].as_mut() else {
                return Dispatch::Done;
            };
            match with_shutdown(shutdown_rx, active.writer.resize(cols, rows)).await {
                Err(()) => Dispatch::Shutdown,
                Ok(Ok(())) => Dispatch::Done,
                Ok(Err(err)) if is_connection_broken(&err) => Dispatch::Disconnected(None),
                Ok(Err(_)) => Dispatch::Done,
            }
        }
        BackendCommand::AttachPane { pane, target } => {
            if pane >= 2 {
                return Dispatch::Done;
            }
            desired_panes[pane] = Some(target.clone());
            reattach_budget[pane] = REATTACH_BUDGET;
            let (cols, rows) = pane_sizes[pane];
            match with_shutdown(
                shutdown_rx,
                attach_pane(
                    &config.paths,
                    pane,
                    &target,
                    cols,
                    rows,
                    next_gen,
                    active_panes,
                    pane_tx,
                ),
            )
            .await
            {
                Err(()) => Dispatch::Shutdown,
                Ok(Ok(())) => Dispatch::Done,
                Ok(Err(err)) if is_connection_broken(&err) => {
                    Dispatch::Disconnected(Some(BackendCommand::AttachPane { pane, target }))
                }
                Ok(Err(err)) => {
                    let _ = event_tx.send(BackendEvent::AttachFailed {
                        pane,
                        target,
                        message: format!("Attach failed: {err}"),
                    });
                    Dispatch::Done
                }
            }
        }
        BackendCommand::DetachPane { pane } => {
            if pane < 2 {
                desired_panes[pane] = None;
                if let Some(prev) = active_panes[pane].take() {
                    prev.reader_task.abort();
                    let _ = event_tx.send(BackendEvent::PaneDetached {
                        pane,
                        session_id: prev.session_id,
                    });
                }
            }
            Dispatch::Done
        }
        BackendCommand::Kill { target } => {
            let retry = BackendCommand::Kill {
                target: target.clone(),
            };
            let label = target.clone();
            rpc_or_retry(
                retry,
                with_shutdown(
                    shutdown_rx,
                    conn.rpc_client.session_kill(&SessionKillParams {
                        target,
                        grace_ms: None,
                        force: false,
                    }),
                )
                .await,
                event_tx,
                move |_| BackendEvent::Banner(format!("Killed {label}")),
                "Kill failed",
            )
        }
        BackendCommand::Remove { target, force } => {
            let retry = BackendCommand::Remove {
                target: target.clone(),
                force,
            };
            let label = target.clone();
            rpc_or_retry(
                retry,
                with_shutdown(
                    shutdown_rx,
                    conn.rpc_client
                        .session_remove(&SessionRemoveParams { target, force }),
                )
                .await,
                event_tx,
                move |_| BackendEvent::Banner(format!("Removed {label}")),
                "Remove failed",
            )
        }
    }
}

fn rpc_or_retry<T>(
    retry: BackendCommand,
    result: Result<Result<T, CoreError>, ()>,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    on_ok: impl FnOnce(T) -> BackendEvent,
    failure_label: &str,
) -> Dispatch {
    match result {
        Err(()) => Dispatch::Shutdown,
        Ok(Ok(value)) => {
            let _ = event_tx.send(on_ok(value));
            Dispatch::Done
        }
        Ok(Err(err)) if is_connection_broken(&err) => Dispatch::Disconnected(Some(retry)),
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("{failure_label}: {err}")));
            Dispatch::Done
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_pane_msg(
    pane_msg: PaneStreamMsg,
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &[(u16, u16); 2],
    active_panes: &mut [Option<ActivePane>; 2],
    reattach_budget: &mut [u8; 2],
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    match pane_msg {
        PaneStreamMsg::Snapshot {
            pane,
            generation,
            session_id,
            bytes,
        } => {
            if is_current_generation(active_panes, pane, generation) {
                reattach_budget[pane] = REATTACH_BUDGET;
                let _ = event_tx.send(BackendEvent::PaneSnapshot {
                    pane,
                    session_id,
                    bytes,
                });
            }
            Dispatch::Done
        }
        PaneStreamMsg::Output {
            pane,
            generation,
            session_id,
            bytes,
        } => {
            if is_current_generation(active_panes, pane, generation) {
                let _ = event_tx.send(BackendEvent::PaneOutput {
                    pane,
                    session_id,
                    bytes,
                });
            }
            Dispatch::Done
        }
        PaneStreamMsg::Closed {
            pane,
            generation,
            session_id,
            error,
        } => {
            if !is_current_generation(active_panes, pane, generation) {
                return Dispatch::Done;
            }
            active_panes[pane] = None;
            let _ = event_tx.send(BackendEvent::PaneDetached { pane, session_id });
            if !error {
                return Dispatch::Done;
            }
            let Some(target) = desired_panes[pane].clone() else {
                return Dispatch::Done;
            };
            if reattach_budget[pane] == 0 {
                let _ = event_tx.send(BackendEvent::AttachFailed {
                    pane,
                    target,
                    message: "Attach stream failed".to_owned(),
                });
                return Dispatch::Done;
            }
            reattach_budget[pane] -= 1;
            let (cols, rows) = pane_sizes[pane];
            match with_shutdown(
                shutdown_rx,
                attach_pane(
                    &config.paths,
                    pane,
                    &target,
                    cols,
                    rows,
                    next_gen,
                    active_panes,
                    pane_tx,
                ),
            )
            .await
            {
                Err(()) => Dispatch::Shutdown,
                Ok(Ok(())) => Dispatch::Done,
                Ok(Err(err)) if is_connection_broken(&err) => Dispatch::Disconnected(None),
                Ok(Err(err)) => {
                    let _ = event_tx.send(BackendEvent::AttachFailed {
                        pane,
                        target,
                        message: format!("Attach failed: {err}"),
                    });
                    Dispatch::Done
                }
            }
        }
    }
}

async fn connect_daemon(paths: &RuntimePaths) -> Result<ConnectedSession, CoreError> {
    let rpc_client = DaemonClient::connect(&paths.socket_path).await?;
    let event_client = DaemonClient::connect(&paths.socket_path).await?;
    let mut subscription = event_client
        .events_subscribe(&EventsSubscribeParams { target: None })
        .await?;

    let (tx, rx) = tokio_mpsc::unbounded_channel();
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

    Ok(ConnectedSession {
        rpc_client,
        events_rx: rx,
        events_task,
    })
}

#[allow(clippy::too_many_arguments)]
async fn attach_pane(
    paths: &RuntimePaths,
    pane: usize,
    target: &str,
    cols: u16,
    rows: u16,
    next_gen: &mut u64,
    active_panes: &mut [Option<ActivePane>; 2],
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
) -> Result<(), CoreError> {
    let client = DaemonClient::connect(&paths.socket_path).await?;
    let attach = client
        .session_attach(&SessionAttachParams {
            target: target.to_owned(),
            cols,
            rows,
        })
        .await?;
    if let Some(prev) = active_panes[pane].take() {
        prev.reader_task.abort();
    }
    let (info, mut reader, writer) = attach.split();
    let session_id = info.session.id.clone();

    let generation = *next_gen;
    *next_gen = next_gen.wrapping_add(1).max(1);

    let tx = pane_tx.clone();
    let reader_session_id = session_id.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match reader.next_event().await {
                Ok(AttachEvent::Snapshot(snap)) => {
                    if tx
                        .send(PaneStreamMsg::Snapshot {
                            pane,
                            generation,
                            session_id: reader_session_id.clone(),
                            bytes: snap.data,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(AttachEvent::Output(bytes)) => {
                    if tx
                        .send(PaneStreamMsg::Output {
                            pane,
                            generation,
                            session_id: reader_session_id.clone(),
                            bytes,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(AttachEvent::Closed) => {
                    let _ = tx.send(PaneStreamMsg::Closed {
                        pane,
                        generation,
                        session_id: reader_session_id,
                        error: false,
                    });
                    break;
                }
                Err(_) => {
                    let _ = tx.send(PaneStreamMsg::Closed {
                        pane,
                        generation,
                        session_id: reader_session_id,
                        error: true,
                    });
                    break;
                }
            }
        }
    });

    active_panes[pane] = Some(ActivePane {
        generation,
        session_id,
        writer,
        reader_task,
    });
    Ok(())
}

async fn wait_offline(
    delay: Duration,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<BackendCommand>,
    shutdown_rx: &mut watch::Receiver<bool>,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &mut [(u16, u16); 2],
    queued: &mut VecDeque<BackendCommand>,
) -> bool {
    if shutdown_requested(shutdown_rx) {
        return false;
    }
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return false;
                }
            }
            _ = &mut sleep => return true,
            cmd = cmd_rx.recv() => {
                match cmd {
                    None | Some(BackendCommand::Shutdown) => return false,
                    Some(cmd) => accept_offline(cmd, desired_panes, pane_sizes, queued),
                }
            }
        }
    }
}

fn accept_offline(
    cmd: BackendCommand,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &mut [(u16, u16); 2],
    queued: &mut VecDeque<BackendCommand>,
) {
    match cmd {
        BackendCommand::AttachPane { pane, target } if pane < 2 => {
            desired_panes[pane] = Some(target);
        }
        BackendCommand::DetachPane { pane } if pane < 2 => {
            desired_panes[pane] = None;
        }
        BackendCommand::Resize { pane, cols, rows } if pane < 2 && cols > 0 && rows > 0 => {
            pane_sizes[pane] = (cols, rows);
        }
        BackendCommand::Spawn { .. }
        | BackendCommand::Kill { .. }
        | BackendCommand::SendText { .. }
        | BackendCommand::Refresh
        | BackendCommand::Remove { .. } => queued.push_back(cmd),
        BackendCommand::SendRawInput { .. }
        | BackendCommand::AttachPane { .. }
        | BackendCommand::DetachPane { .. }
        | BackendCommand::Resize { .. }
        | BackendCommand::Shutdown => {}
    }
}

fn is_current_generation(active_panes: &[Option<ActivePane>; 2], pane: usize, gen_id: u64) -> bool {
    pane < 2
        && active_panes[pane]
            .as_ref()
            .is_some_and(|active| active.generation == gen_id)
}

fn teardown_all_panes(active_panes: &mut [Option<ActivePane>; 2]) {
    for slot in active_panes.iter_mut() {
        if let Some(active) = slot.take() {
            active.reader_task.abort();
        }
    }
}

fn is_connection_broken(err: &CoreError) -> bool {
    matches!(
        err,
        CoreError::DaemonNotRunning { .. }
            | CoreError::ConnectionClosed { .. }
            | CoreError::Io(_)
            | CoreError::RpcTimeout { .. }
            | CoreError::ResponseIdMismatch { .. }
    )
}

fn spawn_cwd_string() -> Option<String> {
    let current = std::env::current_dir().ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve_spawn_cwd(current.as_deref(), home.as_deref())
        .map(|path| path.to_string_lossy().into_owned())
}

fn shutdown_requested(shutdown_rx: &watch::Receiver<bool>) -> bool {
    *shutdown_rx.borrow()
}

async fn with_shutdown<T>(
    shutdown: &mut watch::Receiver<bool>,
    fut: impl Future<Output = T>,
) -> Result<T, ()> {
    if shutdown_requested(shutdown) {
        return Err(());
    }
    tokio::pin!(fut);
    tokio::select! {
        biased;
        changed = shutdown.changed() => {
            if changed.is_err() || *shutdown.borrow() {
                Err(())
            } else {
                Ok(fut.await)
            }
        }
        result = &mut fut => Ok(result),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn resolve_wells_cli_binary_prefers_sibling_then_env_then_path() {
        let dir = std::env::temp_dir().join(format!("wells-bin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let fake_app = dir.join("wells-app");
        let fake_cli = dir.join("wells");
        fs::write(&fake_app, "").expect("write fake app");
        fs::write(&fake_cli, "").expect("write fake cli");

        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app.clone()), Some("/custom/wells".into())),
            fake_cli
        );

        fs::remove_file(&fake_cli).expect("remove sibling");
        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app.clone()), Some("/custom/wells".into())),
            PathBuf::from("/custom/wells")
        );

        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app), Some("   ".into())),
            PathBuf::from("wells")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_connection_includes_timeout_and_mismatched_id() {
        assert!(is_connection_broken(&CoreError::RpcTimeout {
            method: "session.list".into(),
            timeout_ms: 5,
        }));
        assert!(is_connection_broken(&CoreError::ResponseIdMismatch {
            method: "session.list".into(),
            expected: 1,
            actual: "9".into(),
        }));
    }

    #[test]
    fn offline_queue_keeps_spawn_kill_text_and_refresh() {
        let mut desired = [None, None];
        let mut sizes = [(DEFAULT_COLS, DEFAULT_ROWS), (DEFAULT_COLS, DEFAULT_ROWS)];
        let mut queued = VecDeque::new();
        accept_offline(
            BackendCommand::Spawn {
                name: Some("q".into()),
                command: vec!["sleep".into()],
                cols: 80,
                rows: 24,
            },
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Kill { target: "q".into() },
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::SendText {
                target: "q".into(),
                text: "hi".into(),
            },
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Refresh,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Resize {
                pane: 0,
                cols: 100,
                rows: 40,
            },
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        assert_eq!(queued.len(), 4);
        assert_eq!(sizes[0], (100, 40));
    }
}

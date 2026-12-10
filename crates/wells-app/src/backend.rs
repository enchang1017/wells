//! Dedicated Tokio async bridge between `wells-app` and `wells-core` over Unix Domain Socket.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;
use tokio::task::JoinHandle;
use wells_core::{AttachEvent, AttachWriter, CoreError, DaemonClient, RuntimePaths};
use wells_protocol::{
    DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, EventsNotification, EventsSubscribeParams,
    SessionAttachParams, SessionId, SessionInfo, SessionKillParams, SessionListParams,
    SessionRemoveParams, SessionSendParams, SessionSpawnParams,
};

/// Environment variable overriding the `wells` CLI binary path used for daemon auto-start.
pub const ENV_WELLS_BIN: &str = "WELLS_BIN";

/// Default delay between daemon reconnect attempts after a disconnect.
pub const DEFAULT_RECONNECT_INTERVAL: Duration = Duration::from_millis(200);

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
    DaemonEvent(DaemonEvent),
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
}

impl AppBackendConfig {
    /// Default desktop configuration: auto-starts the daemon on initial launch if absent.
    pub fn new(paths: RuntimePaths) -> Self {
        Self {
            paths,
            autostart_daemon: true,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
        }
    }
}

/// Resolves the `wells` CLI executable path used to auto-start `wells-core`.
///
/// Lookup order:
/// 1. Sibling `wells` next to `std::env::current_exe()` (works inside `Wells.app/Contents/MacOS/`
///    and Cargo `target/{debug,release}/`).
/// 2. `WELLS_BIN` environment variable if non-empty.
/// 3. Bare `"wells"` resolved via `PATH`.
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
/// Dropping [`AppBackend`] closes all client sockets cleanly and stops the local worker thread
/// without stopping `wells-core` or any managed agent sessions.
pub struct AppBackend {
    paths: RuntimePaths,
    cmd_tx: tokio_mpsc::UnboundedSender<BackendCommand>,
    event_rx: std_mpsc::Receiver<BackendEvent>,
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
        let paths = config.paths.clone();

        let worker = thread::Builder::new()
            .name("wells-app-backend".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to create wells-app Tokio runtime");
                runtime.block_on(run_backend_loop(config, cmd_rx, event_tx));
            })
            .expect("failed to spawn wells-app-backend thread");

        Self {
            paths,
            cmd_tx,
            event_rx,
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
        let _ = self.cmd_tx.send(BackendCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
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

async fn run_backend_loop(
    config: AppBackendConfig,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<BackendCommand>,
    event_tx: std_mpsc::Sender<BackendEvent>,
) {
    let mut desired_panes: [Option<String>; 2] = [None, None];
    let mut pane_sizes: [(u16, u16); 2] =
        [(DEFAULT_COLS, DEFAULT_ROWS), (DEFAULT_COLS, DEFAULT_ROWS)];
    let mut active_panes: [Option<ActivePane>; 2] = [None, None];
    let mut next_gen: u64 = 1;
    let (pane_tx, mut pane_rx) = tokio_mpsc::unbounded_channel::<PaneStreamMsg>();

    let mut tried_initial_autostart = false;

    'outer: loop {
        // Attempt to connect to `wells-core`.
        let conn = match connect_daemon(&config.paths).await {
            Ok(conn) => conn,
            Err(CoreError::DaemonNotRunning { .. })
                if config.autostart_daemon && !tried_initial_autostart =>
            {
                tried_initial_autostart = true;
                let wells_bin = resolve_wells_cli_binary();
                match wells_core::ensure_running(
                    &wells_bin,
                    &config.paths,
                    Some(&config.paths.socket_path),
                    true,
                )
                .await
                {
                    Ok(_) => match connect_daemon(&config.paths).await {
                        Ok(conn) => conn,
                        Err(err) => {
                            let _ = event_tx
                                .send(BackendEvent::Banner(format!("Waiting for daemon: {err}")));
                            if !wait_or_process_offline_commands(
                                config.reconnect_interval,
                                &mut cmd_rx,
                                &mut desired_panes,
                                &mut pane_sizes,
                            )
                            .await
                            {
                                break 'outer;
                            }
                            continue 'outer;
                        }
                    },
                    Err(err) => {
                        let _ = event_tx.send(BackendEvent::Banner(format!(
                            "Daemon auto-start unavailable ({}): {err}",
                            wells_bin.display()
                        )));
                        if !wait_or_process_offline_commands(
                            config.reconnect_interval,
                            &mut cmd_rx,
                            &mut desired_panes,
                            &mut pane_sizes,
                        )
                        .await
                        {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                }
            }
            Err(_) => {
                if !wait_or_process_offline_commands(
                    config.reconnect_interval,
                    &mut cmd_rx,
                    &mut desired_panes,
                    &mut pane_sizes,
                )
                .await
                {
                    break 'outer;
                }
                continue 'outer;
            }
        };

        // Mark autostart as satisfied once we successfully connect so an intentional daemon
        // shutdown/restart enters clean passive reconnect mode.
        tried_initial_autostart = true;
        let _ = event_tx.send(BackendEvent::Connected(true));

        let mut conn = conn;

        // Initial session list sync.
        match conn
            .rpc_client
            .session_list(&SessionListParams {
                include_exited: true,
            })
            .await
        {
            Ok(listed) => {
                let _ = event_tx.send(BackendEvent::SessionsReplaced(listed.sessions));
            }
            Err(_) => {
                teardown_all_panes(&mut active_panes);
                conn.shutdown();
                let _ = event_tx.send(BackendEvent::Connected(false));
                continue 'outer;
            }
        }

        // Re-attach any panes that were desired prior to connect/reconnect.
        for pane in 0..2 {
            if let Some(target) = desired_panes[pane].clone() {
                let (cols, rows) = pane_sizes[pane];
                let _ = attach_pane(
                    &config.paths,
                    pane,
                    &target,
                    cols,
                    rows,
                    &mut next_gen,
                    &mut active_panes,
                    &pane_tx,
                )
                .await;
            }
        }

        // Connected event loop.
        let mut should_shutdown = false;
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        should_shutdown = true;
                        break;
                    };
                    match cmd {
                        BackendCommand::Shutdown => {
                            should_shutdown = true;
                            break;
                        }
                        BackendCommand::Refresh => {
                            match conn
                                .rpc_client
                                .session_list(&SessionListParams {
                                    include_exited: true,
                                })
                                .await
                            {
                                Ok(listed) => {
                                    let _ = event_tx.send(BackendEvent::SessionsReplaced(listed.sessions));
                                }
                                Err(err) if is_connection_broken(&err) => break,
                                Err(err) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Refresh failed: {err}")));
                                }
                            }
                        }
                        BackendCommand::Spawn { name, command } => {
                            let cwd = std::env::current_dir()
                                .ok()
                                .map(|p| p.to_string_lossy().into_owned());
                            match conn
                                .rpc_client
                                .session_spawn(&SessionSpawnParams {
                                    name,
                                    command,
                                    cwd,
                                    env: BTreeMap::new(),
                                    cols: Some(DEFAULT_COLS),
                                    rows: Some(DEFAULT_ROWS),
                                })
                                .await
                            {
                                Ok(spawned) => {
                                    let label = spawned
                                        .session
                                        .name
                                        .clone()
                                        .unwrap_or_else(|| spawned.session.id.to_string());
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Spawned {label}")));
                                }
                                Err(err) if is_connection_broken(&err) => break,
                                Err(err) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Spawn failed: {err}")));
                                }
                            }
                        }
                        BackendCommand::SendText { target, text } => {
                            match conn
                                .rpc_client
                                .session_send(&SessionSendParams {
                                    target: target.clone(),
                                    text: Some(text),
                                    no_enter: false,
                                    keys: Vec::new(),
                                })
                                .await
                            {
                                Ok(_) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Sent reply to {target}")));
                                }
                                Err(err) if is_connection_broken(&err) => break,
                                Err(err) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Send failed: {err}")));
                                }
                            }
                        }
                        BackendCommand::SendRawInput { pane, bytes } => {
                            if pane < 2
                                && !bytes.is_empty()
                                && let Some(active) = active_panes[pane].as_mut()
                                && let Err(err) = active.writer.send_input(&bytes).await
                            {
                                let _ = event_tx.send(BackendEvent::Banner(format!(
                                    "Terminal input failed: {err}"
                                )));
                            }
                        }
                        BackendCommand::Resize { pane, cols, rows } => {
                            if pane < 2 && cols > 0 && rows > 0 {
                                pane_sizes[pane] = (cols, rows);
                                if let Some(active) = active_panes[pane].as_mut() {
                                    let _ = active.writer.resize(cols, rows).await;
                                }
                            }
                        }
                        BackendCommand::AttachPane { pane, target } => {
                            if pane < 2 {
                                desired_panes[pane] = Some(target.clone());
                                let (cols, rows) = pane_sizes[pane];
                                if let Err(err) = attach_pane(
                                    &config.paths,
                                    pane,
                                    &target,
                                    cols,
                                    rows,
                                    &mut next_gen,
                                    &mut active_panes,
                                    &pane_tx,
                                )
                                .await
                                {
                                    if is_connection_broken(&err) {
                                        break;
                                    }
                                    let _ = event_tx.send(BackendEvent::Banner(format!(
                                        "Attach failed: {err}"
                                    )));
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
                        }
                        BackendCommand::Kill { target } => {
                            match conn
                                .rpc_client
                                .session_kill(&SessionKillParams {
                                    target: target.clone(),
                                    grace_ms: None,
                                    force: false,
                                })
                                .await
                            {
                                Ok(_) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Killed {target}")));
                                }
                                Err(err) if is_connection_broken(&err) => break,
                                Err(err) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Kill failed: {err}")));
                                }
                            }
                        }
                        BackendCommand::Remove { target, force } => {
                            match conn
                                .rpc_client
                                .session_remove(&SessionRemoveParams {
                                    target: target.clone(),
                                    force,
                                })
                                .await
                            {
                                Ok(_) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Removed {target}")));
                                }
                                Err(err) if is_connection_broken(&err) => break,
                                Err(err) => {
                                    let _ = event_tx.send(BackendEvent::Banner(format!("Remove failed: {err}")));
                                }
                            }
                        }
                    }
                }

                ev = conn.events_rx.recv() => {
                    match ev {
                        Some(Ok(Some(notif))) => {
                            if notif.lagged.is_some() {
                                if let Ok(listed) = conn
                                    .rpc_client
                                    .session_list(&SessionListParams {
                                        include_exited: true,
                                    })
                                    .await
                                {
                                    let _ = event_tx.send(BackendEvent::SessionsReplaced(listed.sessions));
                                }
                            } else {
                                let _ = event_tx.send(BackendEvent::DaemonEvent(notif.event));
                            }
                        }
                        None | Some(Ok(None)) | Some(Err(_)) => {
                            // Daemon disconnected; drop connection and enter reconnect loop.
                            break;
                        }
                    }
                }

                pane_msg = pane_rx.recv() => {
                    let Some(pane_msg) = pane_msg else {
                        continue;
                    };
                    match pane_msg {
                        PaneStreamMsg::Snapshot { pane, generation, session_id, bytes } => {
                            if is_current_generation(&active_panes, pane, generation) {
                                let _ = event_tx.send(BackendEvent::PaneSnapshot {
                                    pane,
                                    session_id,
                                    bytes,
                                });
                            }
                        }
                        PaneStreamMsg::Output { pane, generation, session_id, bytes } => {
                            if is_current_generation(&active_panes, pane, generation) {
                                let _ = event_tx.send(BackendEvent::PaneOutput {
                                    pane,
                                    session_id,
                                    bytes,
                                });
                            }
                        }
                        PaneStreamMsg::Closed { pane, generation, session_id } => {
                            if is_current_generation(&active_panes, pane, generation) {
                                active_panes[pane] = None;
                                let _ = event_tx.send(BackendEvent::PaneDetached {
                                    pane,
                                    session_id,
                                });
                            }
                        }
                    }
                }
            }
        }

        teardown_all_panes(&mut active_panes);
        conn.shutdown();

        if should_shutdown {
            break 'outer;
        }

        let _ = event_tx.send(BackendEvent::Connected(false));

        if !wait_or_process_offline_commands(
            config.reconnect_interval,
            &mut cmd_rx,
            &mut desired_panes,
            &mut pane_sizes,
        )
        .await
        {
            break 'outer;
        }
    }

    teardown_all_panes(&mut active_panes);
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
    if let Some(prev) = active_panes[pane].take() {
        prev.reader_task.abort();
    }

    let client = DaemonClient::connect(&paths.socket_path).await?;
    let attach = client
        .session_attach(&SessionAttachParams {
            target: target.to_owned(),
            cols,
            rows,
        })
        .await?;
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
                Ok(AttachEvent::Closed) | Err(_) => {
                    let _ = tx.send(PaneStreamMsg::Closed {
                        pane,
                        generation,
                        session_id: reader_session_id,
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

/// Sleeps for `delay` while continuing to accept `Shutdown`, `AttachPane`, `DetachPane`, and `Resize`.
/// Returns `false` if the worker should shut down.
async fn wait_or_process_offline_commands(
    delay: Duration,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<BackendCommand>,
    desired_panes: &mut [Option<String>; 2],
    pane_sizes: &mut [(u16, u16); 2],
) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            cmd = cmd_rx.recv() => {
                match cmd {
                    None | Some(BackendCommand::Shutdown) => return false,
                    Some(BackendCommand::AttachPane { pane, target }) if pane < 2 => {
                        desired_panes[pane] = Some(target);
                    }
                    Some(BackendCommand::DetachPane { pane }) if pane < 2 => {
                        desired_panes[pane] = None;
                    }
                    Some(BackendCommand::Resize { pane, cols, rows })
                        if pane < 2 && cols > 0 && rows > 0 =>
                    {
                        pane_sizes[pane] = (cols, rows);
                    }
                    Some(_) => {}
                }
            }
        }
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
        CoreError::DaemonNotRunning { .. } | CoreError::ConnectionClosed { .. } | CoreError::Io(_)
    )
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

        // 1. Sibling `wells` next to current_exe wins over WELLS_BIN and PATH.
        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app.clone()), Some("/custom/wells".into())),
            fake_cli
        );

        // 2. Without sibling, WELLS_BIN wins over PATH.
        fs::remove_file(&fake_cli).expect("remove sibling");
        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app.clone()), Some("/custom/wells".into())),
            PathBuf::from("/custom/wells")
        );

        // 3. Without sibling or WELLS_BIN, falls back to "wells" on PATH.
        assert_eq!(
            resolve_wells_cli_binary_with(Some(fake_app), Some("   ".into())),
            PathBuf::from("wells")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

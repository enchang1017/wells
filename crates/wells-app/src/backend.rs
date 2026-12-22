//! Dedicated Tokio async bridge between `wells-app` and `wells-core` over Unix Domain Socket.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use wells_core::{
    AgentRegistry, AttachEvent, AttachWriter, CoreError, DaemonClient, ReviveTeamOverride,
    RuntimePaths, SessionRecord, TeamRecord, TeamStore, build_revive_spawn_params,
    git_status_short, read_json, record_path, resolve_record, scan_records, team_record_path,
};
use wells_protocol::{
    AgentKind, DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, EventsNotification, EventsSubscribeParams,
    SessionAdoptParams, SessionAttachParams, SessionId, SessionInfo, SessionKillParams,
    SessionListParams, SessionQuickReplyParams, SessionReadParams, SessionRemoveParams,
    SessionSendParams, SessionSpawnParams, SessionUpdateMetaParams, TeamRole,
};

use crate::launch::{AutostartGate, daemon_launch_env, resolve_spawn_cwd};
use crate::layout::PaneId;
use crate::remote::{
    LinkKind, MachineScope, OfflineAction, RemoteLinkConfig, RetryDelay, check_remote_protocol,
    dropped_input_message, may_replay_after_disconnect, offline_action, offline_spawn_message,
    prepare_remote_link,
};
use crate::restore_spawn::{ResumePrep, ResumeSpawn};
use crate::state::{GitSummary, InspectorData, TimelineEntry};
use crate::terminal::TERMINAL_SCROLLBACK_LINES;

/// Environment variable overriding the `wells` CLI binary path used for daemon auto-start.
pub const ENV_WELLS_BIN: &str = "WELLS_BIN";

/// Default delay between daemon reconnect attempts after a disconnect.
pub const DEFAULT_RECONNECT_INTERVAL: Duration = Duration::from_millis(200);

/// How long `Drop` waits for the worker before detaching it.
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Stream-error reattach attempts per pane before the UI is told attach failed.
const REATTACH_BUDGET: u8 = 3;

/// Maximum number of audit timeline entries sent to the Inspector UI.
const MAX_INSPECTOR_TIMELINE: usize = 30;

/// Team membership selected in the folder launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchDestination {
    /// Launch a session without team membership.
    Standalone,
    /// Create a team with this name and launch its lead.
    NewTeam(String),
    /// Join a team by its exact persisted ID.
    ExistingTeam(String),
}

/// A launcher request targeting an explicit working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderLaunch {
    pub cwd: String,
    pub destination: LaunchDestination,
    pub name: Option<String>,
    pub command: Vec<String>,
    pub agent_kind: Option<AgentKind>,
    pub extras: Option<Box<crate::workflow_launch::LaunchExtras>>,
}

/// Canonical folder and active teams that use that directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFolder {
    pub cwd: String,
    pub teams: Vec<TeamRecord>,
}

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
    /// Spawn a new managed PTY session (inheriting optional `cwd`) and immediately attach it
    /// to `pane_id` for live terminal streaming (`⌘D`, `⌘⇧D`, `⌘T`).
    SpawnIntoPane {
        /// Target split pane to attach the newly spawned session into.
        pane_id: PaneId,
        /// Optional human-readable unique session name.
        name: Option<String>,
        /// Command argv (`empty` lets the daemon default to `$SHELL`).
        command: Vec<String>,
        /// Optional working directory inherited from the previously focused pane.
        cwd: Option<String>,
        /// Initial width in columns. `0` falls back to stored pane size or [`DEFAULT_COLS`].
        cols: u16,
        /// Initial height in rows. `0` falls back to stored pane size or [`DEFAULT_ROWS`].
        rows: u16,
    },
    ResumeIntoPane {
        pane_id: PaneId,
        params: Box<SessionSpawnParams>,
        replaces: String,
        cols: u16,
        rows: u16,
    },
    /// Validate a typed folder and find active teams using it.
    InspectLaunchFolder {
        request_id: u64,
        cwd: String,
        preferred_team: Option<String>,
    },
    /// Archive a team whose members have all exited.
    ArchiveTeam { team_id: String },
    /// Start a folder session and attach its pane.
    LaunchIntoPane {
        pane_id: PaneId,
        request: FolderLaunch,
        cols: u16,
        rows: u16,
    },
    /// Send text (with trailing Enter) to `target` via `session.send`.
    SendText {
        /// Target session ID or name.
        target: String,
        /// Reply text to write.
        text: String,
    },
    /// Send a quick reply via `session.quick_reply`, clearing `Blocked` attention state.
    QuickReply {
        /// Target session ID or name.
        target: String,
        /// Reply text to write to the PTY.
        text: String,
        /// If `true`, do not append a trailing `\r`.
        no_enter: bool,
    },
    /// Promote `target` to Team Lead for `team_id`, demoting any previous lead.
    PromoteLead {
        /// Team ID or team name.
        team_id: String,
        /// Session ID or name to promote.
        target: String,
    },
    /// Adopt an already-running standalone session into a new or existing team.
    AdoptSession {
        /// Stable live session ID to adopt.
        session_id: String,
        /// Existing team ID, or a new team name when `create_team` is true.
        team: String,
        /// Create a new team and make the session its lead.
        create_team: bool,
    },
    /// Revive a single persisted session via `build_revive_spawn_params` + `session.spawn`.
    ReviveSession {
        /// Historical session ID (or name) to revive.
        session_id: String,
    },
    /// Revive a persisted team (Lead first, then non-running Workers) and update `TeamStore`.
    ReviveTeam {
        /// Team ID or team name to revive.
        team_id: String,
    },
    /// Asynchronously load persisted sessions & teams from disk without blocking UI.
    RefreshHistory,
    /// Asynchronously load git branch/status summary & audit timeline for an inspected session.
    RefreshInspector {
        /// Inspected session ID.
        session_id: String,
        /// Effective working directory (`worktree_path` if set, else `cwd`).
        cwd: String,
    },
    /// Read the trailing rendered lines of a session for the Output panel (F49).
    ReadOutput {
        /// Correlates the reply with the panel request.
        request_id: u64,
        /// Session ID.
        target: String,
        /// Maximum trailing lines.
        lines: usize,
    },
    /// Forward raw terminal keystroke bytes to an attached pane via `session.input`.
    SendRawInput {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Raw bytes encoded for PTY stdin.
        bytes: Vec<u8>,
    },
    /// Notify the daemon of updated terminal dimensions for an attached pane.
    Resize {
        /// Target pane identifier.
        pane_id: PaneId,
        /// New width in columns.
        cols: u16,
        /// New height in rows.
        rows: u16,
    },
    /// Attach `pane_id` to `target` for live streaming terminal I/O.
    AttachPane {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Session ID, name, or unique prefix.
        target: String,
    },
    /// Detach `pane_id` from its currently attached session (never kills the daemon session).
    DetachPane {
        /// Target pane identifier.
        pane_id: PaneId,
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
    /// Build comparison against the connected daemon (`None` when builds match).
    DaemonVersionChecked(Option<String>),
    /// Full session list snapshot from `session.list`.
    SessionsReplaced(Vec<SessionInfo>),
    /// Incremental live event from `events.subscribe`.
    DaemonEvent(Box<DaemonEvent>),
    /// Off-UI-thread persisted session & team history snapshot.
    HistoryLoaded {
        /// Persisted session records from `SessionStore`.
        sessions: Vec<SessionRecord>,
        /// Persisted team records from `TeamStore`.
        teams: Vec<TeamRecord>,
    },
    /// Off-UI-thread Inspector details (git summary & audit timeline) for one session.
    InspectorLoaded(InspectorData),
    /// Result of off-thread folder validation and team discovery.
    LaunchFolderInspected {
        request_id: u64,
        result: Result<LaunchFolder, String>,
    },
    /// A session spawned via [`BackendCommand::SpawnIntoPane`] is ready and being attached.
    PaneSpawned {
        /// Target pane identifier that owns the newly spawned session.
        pane_id: PaneId,
        /// Spawned session metadata from `wells-core`.
        session: Box<SessionInfo>,
    },
    /// [`BackendCommand::SpawnIntoPane`] failed before attaching.
    PaneSpawnFailed {
        /// Target pane identifier that failed to spawn.
        pane_id: PaneId,
        /// Human-readable failure.
        message: String,
    },
    PaneMatchedRunning {
        pane_id: PaneId,
        session_id: String,
    },
    /// Existing live session was adopted into a team without replacing its terminal pane.
    SessionAdopted(Box<SessionInfo>),
    /// Adoption failed for the requested live session.
    AdoptSessionFailed {
        session_id: String,
        message: String,
    },
    /// Initial ANSI-formatted terminal snapshot received after `session.attach`.
    PaneSnapshot {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Attached session ID.
        session_id: SessionId,
        /// Raw ANSI snapshot bytes for `TerminalGrid::feed`.
        bytes: Vec<u8>,
        /// Best-effort pre-existing rendered lines from `session.read` for scrollback hydration.
        scrollback_lines: Vec<String>,
    },
    /// Live raw PTY output chunk for an attached pane.
    PaneOutput {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Attached session ID.
        session_id: SessionId,
        /// Raw PTY output bytes for `TerminalGrid::feed`.
        bytes: Vec<u8>,
    },
    /// Attached pane stream closed (session exited or detached).
    PaneDetached {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Detached session ID.
        session_id: SessionId,
    },
    /// `session.attach` failed. A previously live pane was left in place.
    AttachFailed {
        /// Target pane identifier.
        pane_id: PaneId,
        /// Target that failed to attach.
        target: String,
        /// Human-readable failure.
        message: String,
    },
    /// Informational or error status message for the UI status bar.
    Banner(String),
    /// Connecting to the daemon failed; the worker retries after a delay.
    LinkFailed(String),
    /// Input was dropped because the link or the pane stream was down; it is never replayed.
    InputDropped {
        pane_id: Option<PaneId>,
        message: String,
    },
    /// Reply to [`BackendCommand::ReadOutput`].
    OutputLoaded {
        request_id: u64,
        target: String,
        result: Result<String, String>,
    },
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
    /// Remote machine reached through its forwarded socket; `None` targets the local daemon.
    pub remote: Option<RemoteLinkConfig>,
}

impl AppBackendConfig {
    /// Default desktop configuration: auto-starts the daemon on initial launch if absent.
    pub fn new(paths: RuntimePaths) -> Self {
        Self {
            paths,
            autostart_daemon: true,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
            daemon_env: daemon_launch_env(),
            remote: None,
        }
    }

    /// Worker configuration for a remote machine: no daemon auto-start, backoff reconnects.
    pub fn for_remote(remote: RemoteLinkConfig) -> Self {
        Self {
            paths: remote.remote_paths(),
            autostart_daemon: false,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
            daemon_env: BTreeMap::new(),
            remote: Some(remote),
        }
    }

    pub fn link_kind(&self) -> LinkKind {
        if self.remote.is_some() {
            LinkKind::Remote
        } else {
            LinkKind::Local
        }
    }

    pub fn scope(&self) -> MachineScope {
        match &self.remote {
            Some(remote) => MachineScope::remote(remote.alias()),
            None => MachineScope::Local,
        }
    }

    fn retry_delay(&self) -> RetryDelay {
        match self.remote {
            Some(_) => RetryDelay::remote(),
            None => RetryDelay::Fixed(self.reconnect_interval),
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
    login_path: Option<String>,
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
        let login_path = config.daemon_env.get("PATH").cloned();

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
            login_path,
            cmd_tx,
            event_rx,
            shutdown_tx,
            worker: Some(worker),
        }
    }

    /// Login-shell `PATH` used to resolve agent CLIs, when known.
    pub fn login_path(&self) -> Option<&str> {
        self.login_path.as_deref()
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
        pane_id: PaneId,
        generation: u64,
        session_id: SessionId,
        bytes: Vec<u8>,
        scrollback_lines: Vec<String>,
    },
    Output {
        pane_id: PaneId,
        generation: u64,
        session_id: SessionId,
        bytes: Vec<u8>,
    },
    Closed {
        pane_id: PaneId,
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
    let mut desired_panes: HashMap<PaneId, String> = HashMap::new();
    let mut pane_sizes: HashMap<PaneId, (u16, u16)> = HashMap::new();
    let mut active_panes: HashMap<PaneId, ActivePane> = HashMap::new();
    let mut reattach_budget: HashMap<PaneId, u8> = HashMap::new();
    let mut next_gen: u64 = 1;
    let (pane_tx, mut pane_rx) = tokio_mpsc::unbounded_channel::<PaneStreamMsg>();
    let mut autostart = AutostartGate::default();
    let mut saw_daemon = false;
    let mut queued: VecDeque<BackendCommand> = VecDeque::new();
    let mut retry = config.retry_delay();

    loop {
        if shutdown_requested(&shutdown_rx) {
            break;
        }

        let conn = match with_shutdown(&mut shutdown_rx, connect_link(&config, &event_tx)).await {
            Err(()) => break,
            Ok(Ok(conn)) => conn,
            Ok(Err(CoreError::DaemonNotRunning { .. }))
                if config.autostart_daemon && !saw_daemon =>
            {
                let wells_bin = resolve_wells_cli_binary();
                if !autostart.should_attempt(&wells_bin) {
                    if !wait_offline(
                        &config,
                        &event_tx,
                        retry.next_delay(),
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
                                    &config,
                                    &event_tx,
                                    retry.next_delay(),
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
                            &config,
                            &event_tx,
                            retry.next_delay(),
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
                    &config,
                    &event_tx,
                    retry.next_delay(),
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

        let mut conn = conn;
        match with_shutdown(&mut shutdown_rx, verify_link(&config, &mut conn)).await {
            Err(()) => break,
            Ok(Ok(warning)) => {
                let _ = event_tx.send(BackendEvent::DaemonVersionChecked(warning));
            }
            Ok(Err(message)) => {
                conn.shutdown();
                let _ = event_tx.send(BackendEvent::LinkFailed(message));
                if !wait_offline(
                    &config,
                    &event_tx,
                    retry.next_delay(),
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
        saw_daemon = true;
        retry.reset();
        let _ = event_tx.send(BackendEvent::Connected(true));
        if config.remote.is_none() {
            spawn_refresh_history(config.paths.clone(), event_tx.clone());
        }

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
                    &config,
                    &event_tx,
                    retry.next_delay(),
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
                &config,
                &event_tx,
                retry.next_delay(),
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
                &config,
                &event_tx,
                retry.next_delay(),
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
                        Dispatch::Disconnected(pending) => {
                            requeue_after_disconnect(pending, &config, &event_tx, &mut queued);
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
            &config,
            &event_tx,
            retry.next_delay(),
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
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &mut HashMap<PaneId, (u16, u16)>,
    active_panes: &mut HashMap<PaneId, ActivePane>,
    reattach_budget: &mut HashMap<PaneId, u8>,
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
            Dispatch::Disconnected(pending) => {
                requeue_after_disconnect(pending, config, event_tx, queued);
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
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &HashMap<PaneId, (u16, u16)>,
    active_panes: &mut HashMap<PaneId, ActivePane>,
    reattach_budget: &mut HashMap<PaneId, u8>,
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    let entries: Vec<(PaneId, String)> = desired_panes
        .iter()
        .map(|(&pane_id, target)| (pane_id, target.clone()))
        .collect();
    for (pane_id, target) in entries {
        if active_panes.contains_key(&pane_id) {
            continue;
        }
        let (cols, rows) = pane_sizes
            .get(&pane_id)
            .copied()
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
        match with_shutdown(
            shutdown_rx,
            attach_pane(
                &config.paths,
                pane_id,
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
                reattach_budget.insert(pane_id, REATTACH_BUDGET);
            }
            Ok(Err(err)) if is_connection_broken(&err) => return false,
            Ok(Err(err)) => {
                let _ = event_tx.send(BackendEvent::AttachFailed {
                    pane_id,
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
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &mut HashMap<PaneId, (u16, u16)>,
    active_panes: &mut HashMap<PaneId, ActivePane>,
    reattach_budget: &mut HashMap<PaneId, u8>,
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    match cmd {
        BackendCommand::Shutdown => Dispatch::Shutdown,
        BackendCommand::RefreshHistory => {
            spawn_refresh_history(config.paths.clone(), event_tx.clone());
            Dispatch::Done
        }
        BackendCommand::RefreshInspector { session_id, cwd } => {
            spawn_refresh_inspector(config.paths.clone(), session_id, cwd, event_tx.clone());
            Dispatch::Done
        }
        BackendCommand::ReadOutput {
            request_id,
            target,
            lines,
        } => {
            spawn_read_output(
                config.paths.clone(),
                event_tx.clone(),
                request_id,
                target,
                lines,
            );
            Dispatch::Done
        }
        BackendCommand::ArchiveTeam { team_id } => {
            archive_team(&config.paths, event_tx, &team_id);
            Dispatch::Done
        }
        BackendCommand::InspectLaunchFolder {
            request_id,
            cwd,
            preferred_team,
        } => {
            inspect_launch_folder(
                config.paths.clone(),
                event_tx.clone(),
                request_id,
                cwd,
                preferred_team,
            );
            Dispatch::Done
        }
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
        ref spawn_command @ (BackendCommand::SpawnIntoPane {
            pane_id,
            cols,
            rows,
            ..
        }
        | BackendCommand::LaunchIntoPane {
            pane_id,
            cols,
            rows,
            ..
        }
        | BackendCommand::ResumeIntoPane {
            pane_id,
            cols,
            rows,
            ..
        }) => {
            let (stored_cols, stored_rows) = pane_sizes
                .get(&pane_id)
                .copied()
                .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
            let cols = if cols == 0 { stored_cols } else { cols };
            let rows = if rows == 0 { stored_rows } else { rows };
            pane_sizes.insert(pane_id, (cols, rows));
            let mut workers: Vec<crate::workflow_launch::WorkerLaunch> = Vec::new();
            let (mut params, pending_team, retry) = match spawn_command {
                BackendCommand::SpawnIntoPane {
                    name, command, cwd, ..
                } => {
                    let effective_cwd = cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| config.remote.is_none().then(spawn_cwd_string).flatten());
                    (
                        SessionSpawnParams {
                            name: name.clone(),
                            command: command.clone(),
                            cwd: effective_cwd,
                            ..Default::default()
                        },
                        None,
                        Some(BackendCommand::SpawnIntoPane {
                            pane_id,
                            name: name.clone(),
                            command: command.clone(),
                            cwd: cwd.clone(),
                            cols,
                            rows,
                        }),
                    )
                }
                BackendCommand::LaunchIntoPane { request, .. } => {
                    workers = request
                        .extras
                        .as_ref()
                        .map(|extras| extras.workers.clone())
                        .unwrap_or_default();
                    let live = live_session_ids(conn).await;
                    match prepare_folder_launch(config, request.clone(), &live) {
                        Ok((params, team)) => (params, team, None),
                        Err(message) => {
                            pane_spawn_failed(event_tx, pane_id, message);
                            return Dispatch::Done;
                        }
                    }
                }
                BackendCommand::ResumeIntoPane {
                    params, replaces, ..
                } => match crate::restore_spawn::prepare_resume(
                    &config.paths,
                    &mut conn.rpc_client,
                    (**params).clone(),
                    replaces,
                )
                .await
                {
                    Ok(ResumePrep::Running(session_id)) => {
                        let _ = event_tx.send(BackendEvent::PaneMatchedRunning {
                            pane_id,
                            session_id,
                        });
                        return Dispatch::Done;
                    }
                    Ok(ResumePrep::Spawn(spawn)) => {
                        let ResumeSpawn {
                            params,
                            team,
                            warning,
                        } = *spawn;
                        if let Some(message) = warning {
                            let _ = event_tx.send(BackendEvent::Banner(message));
                        }
                        let team = team.map(|(store, record)| PendingTeam {
                            becomes_lead: params.role == Some(TeamRole::Lead),
                            store,
                            record,
                            is_new: false,
                            replaces: Some(SessionId::new(replaces.clone())),
                        });
                        (params, team, None)
                    }
                    Err(message) => {
                        pane_spawn_failed(event_tx, pane_id, message);
                        return Dispatch::Done;
                    }
                },
                _ => unreachable!("only pane spawn commands match this arm"),
            };
            params.cols = Some(cols);
            params.rows = Some(rows);

            // Let a submitted launcher request finish if the view closes, so a successful
            // spawn can still be recorded in TeamStore.
            let result = if retry.is_some() {
                let Ok(result) =
                    with_shutdown(shutdown_rx, conn.rpc_client.session_spawn(&params)).await
                else {
                    return Dispatch::Shutdown;
                };
                result
            } else {
                conn.rpc_client.session_spawn(&params).await
            };
            let spawned = match result {
                Ok(res) => res.session,
                Err(err) if is_connection_broken(&err) => {
                    if retry.is_none() {
                        pane_spawn_failed(
                            event_tx,
                            pane_id,
                            format!(
                                "Launch result unavailable: {err}. Check for the session before trying again."
                            ),
                        );
                    }
                    return Dispatch::Disconnected(retry);
                }
                Err(err) => {
                    if let CoreError::RpcError(_) = err
                        && let Some(team) = pending_team
                    {
                        team.remove_empty_new_team();
                    }
                    pane_spawn_failed(event_tx, pane_id, format!("Spawn failed: {err}"));
                    return Dispatch::Done;
                }
            };

            let worker_team = pending_team.as_ref().map(|team| team.record.clone());
            let team_update = pending_team.map(|team| team.add_member(spawned.id.clone()));
            let target = spawned.id.as_str().to_owned();
            let lead_id = spawned.id.clone();
            let _ = event_tx.send(BackendEvent::PaneSpawned {
                pane_id,
                session: Box::new(spawned),
            });
            if let Some(record) = worker_team.as_ref().filter(|_| !workers.is_empty()) {
                crate::workflow_launch::spawn_workers(
                    &mut conn.rpc_client,
                    &config.paths,
                    record,
                    &lead_id,
                    &workers,
                    config.daemon_env.get("PATH").map(String::as_str),
                    event_tx,
                )
                .await;
            }
            if let Some(update) = team_update {
                if let Err(err) = update {
                    let _ = event_tx.send(BackendEvent::Banner(format!(
                        "Session {target} started, but team membership could not be saved: {err}"
                    )));
                }
                spawn_refresh_history(config.paths.clone(), event_tx.clone());
            }
            desired_panes.insert(pane_id, target.clone());
            reattach_budget.insert(pane_id, REATTACH_BUDGET);

            match with_shutdown(
                shutdown_rx,
                attach_pane(
                    &config.paths,
                    pane_id,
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
                    Dispatch::Disconnected(Some(BackendCommand::AttachPane { pane_id, target }))
                }
                Ok(Err(err)) => {
                    let _ = event_tx.send(BackendEvent::AttachFailed {
                        pane_id,
                        target,
                        message: format!("Attach failed: {err}"),
                    });
                    Dispatch::Done
                }
            }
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
        BackendCommand::QuickReply {
            target,
            text,
            no_enter,
        } => {
            let retry = BackendCommand::QuickReply {
                target: target.clone(),
                text: text.clone(),
                no_enter,
            };
            let label = target.clone();
            rpc_or_retry(
                retry,
                with_shutdown(
                    shutdown_rx,
                    conn.rpc_client.quick_reply(SessionQuickReplyParams {
                        target,
                        text,
                        no_enter,
                    }),
                )
                .await,
                event_tx,
                move |_| BackendEvent::Banner(format!("Quick replied to {label}")),
                "Quick reply failed",
            )
        }
        BackendCommand::PromoteLead { team_id, target } => {
            handle_promote_lead(config, event_tx, conn, team_id, target, shutdown_rx).await
        }
        BackendCommand::AdoptSession {
            session_id,
            team,
            create_team,
        } => {
            handle_adopt_session(
                config,
                event_tx,
                conn,
                session_id,
                team,
                create_team,
                shutdown_rx,
            )
            .await
        }
        BackendCommand::ReviveSession { session_id } => {
            handle_revive_session(config, event_tx, conn, session_id, shutdown_rx).await
        }
        BackendCommand::ReviveTeam { team_id } => {
            handle_revive_team(config, event_tx, conn, team_id, shutdown_rx).await
        }
        BackendCommand::SendRawInput { pane_id, bytes } => {
            if bytes.is_empty() {
                return Dispatch::Done;
            }
            let Some(active) = active_panes.get_mut(&pane_id) else {
                let _ = event_tx.send(BackendEvent::InputDropped {
                    pane_id: Some(pane_id),
                    message: "Input not sent: the terminal is reattaching. Type again once it \
                              shows LIVE."
                        .to_owned(),
                });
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
        BackendCommand::Resize {
            pane_id,
            cols,
            rows,
        } => {
            if cols == 0 || rows == 0 {
                return Dispatch::Done;
            }
            pane_sizes.insert(pane_id, (cols, rows));
            let Some(active) = active_panes.get_mut(&pane_id) else {
                return Dispatch::Done;
            };
            match with_shutdown(shutdown_rx, active.writer.resize(cols, rows)).await {
                Err(()) => Dispatch::Shutdown,
                Ok(Ok(())) => Dispatch::Done,
                Ok(Err(err)) if is_connection_broken(&err) => Dispatch::Disconnected(None),
                Ok(Err(_)) => Dispatch::Done,
            }
        }
        BackendCommand::AttachPane { pane_id, target } => {
            desired_panes.insert(pane_id, target.clone());
            reattach_budget.insert(pane_id, REATTACH_BUDGET);
            let (cols, rows) = pane_sizes
                .get(&pane_id)
                .copied()
                .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
            match with_shutdown(
                shutdown_rx,
                attach_pane(
                    &config.paths,
                    pane_id,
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
                    Dispatch::Disconnected(Some(BackendCommand::AttachPane { pane_id, target }))
                }
                Ok(Err(err)) => {
                    let _ = event_tx.send(BackendEvent::AttachFailed {
                        pane_id,
                        target,
                        message: format!("Attach failed: {err}"),
                    });
                    Dispatch::Done
                }
            }
        }
        BackendCommand::DetachPane { pane_id } => {
            desired_panes.remove(&pane_id);
            pane_sizes.remove(&pane_id);
            reattach_budget.remove(&pane_id);
            if let Some(prev) = active_panes.remove(&pane_id) {
                prev.reader_task.abort();
                let _ = event_tx.send(BackendEvent::PaneDetached {
                    pane_id,
                    session_id: prev.session_id,
                });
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

async fn handle_adopt_session(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    session_id: String,
    target: String,
    create_team: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    let failed_session_id = session_id.clone();
    let fail = |message: String| {
        let _ = event_tx.send(BackendEvent::AdoptSessionFailed {
            session_id: failed_session_id.clone(),
            message,
        });
        Dispatch::Done
    };
    match with_shutdown(
        shutdown_rx,
        conn.rpc_client.session_adopt(&SessionAdoptParams {
            session_id: SessionId::new(session_id.clone()),
            team: target.clone(),
            create_team,
        }),
    )
    .await
    {
        Err(()) => Dispatch::Shutdown,
        Ok(Ok(result)) => {
            let _ = event_tx.send(BackendEvent::SessionAdopted(Box::new(result.session)));
            spawn_refresh_history(config.paths.clone(), event_tx.clone());
            Dispatch::Done
        }
        Ok(Err(err)) if is_connection_broken(&err) => {
            let _ = event_tx.send(BackendEvent::AdoptSessionFailed {
                session_id,
                message: "Connection lost while adopting; the daemon may have completed the operation. Refresh sessions before retrying.".into(),
            });
            Dispatch::Disconnected(None)
        }
        Ok(Err(err)) => fail(err.to_string()),
    }
}

async fn handle_promote_lead(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    team_id: String,
    target: String,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    let store = match TeamStore::open(&config.paths) {
        Ok(s) => s,
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Promote lead failed: {err}")));
            return Dispatch::Done;
        }
    };
    let team = match store.find_team(&team_id) {
        Ok(team) => team,
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Promote lead failed: {err}")));
            return Dispatch::Done;
        }
    };

    let target_session = match with_shutdown(shutdown_rx, conn.rpc_client.session_get(&target))
        .await
    {
        Err(()) => return Dispatch::Shutdown,
        Ok(Ok(res)) => res.session.id,
        Ok(Err(err)) if is_connection_broken(&err) => {
            return Dispatch::Disconnected(Some(BackendCommand::PromoteLead { team_id, target }));
        }
        Ok(Err(_)) => SessionId::new(&target),
    };

    let (updated_team, previous_lead) =
        match store.promote_lead(&team.team_id, target_session.clone()) {
            Ok(res) => res,
            Err(err) => {
                let _ = event_tx.send(BackendEvent::Banner(format!("Promote lead failed: {err}")));
                return Dispatch::Done;
            }
        };

    if let Some(ref prev_id) = previous_lead
        && prev_id != &target_session
    {
        let _ = with_shutdown(
            shutdown_rx,
            conn.rpc_client
                .session_update_meta(&SessionUpdateMetaParams {
                    target: prev_id.to_string(),
                    role: Some(TeamRole::Worker),
                    ..Default::default()
                }),
        )
        .await;
    }

    match with_shutdown(
        shutdown_rx,
        conn.rpc_client
            .session_update_meta(&SessionUpdateMetaParams {
                target: target_session.to_string(),
                team_id: Some(updated_team.team_id.clone()),
                team_name: Some(updated_team.name.clone()),
                role: Some(TeamRole::Lead),
                ..Default::default()
            }),
    )
    .await
    {
        Err(()) => return Dispatch::Shutdown,
        Ok(Ok(updated)) => {
            let label = updated
                .session
                .name
                .unwrap_or_else(|| updated.session.id.to_string());
            let _ = event_tx.send(BackendEvent::Banner(format!(
                "Promoted {label} to Lead of {}",
                updated_team.name
            )));
        }
        Ok(Err(err)) if is_connection_broken(&err) => {
            return Dispatch::Disconnected(Some(BackendCommand::PromoteLead { team_id, target }));
        }
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!(
                "Updated team store, live meta sync failed: {err}"
            )));
        }
    }

    spawn_refresh_history(config.paths.clone(), event_tx.clone());
    Dispatch::Done
}

async fn handle_revive_session(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    session_id: String,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    let state_dir = config.paths.state_dir.clone();
    let target_lookup = session_id.clone();
    let record_res = tokio::task::spawn_blocking(move || {
        let scan = scan_records(&state_dir)?;
        let found = resolve_record(&scan.records, &target_lookup)
            .cloned()
            .map_err(CoreError::RpcError)?;
        Ok::<SessionRecord, CoreError>(found)
    })
    .await;

    let record = match record_res {
        Ok(Ok(record)) => record,
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive failed: {err}")));
            return Dispatch::Done;
        }
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive failed: {err}")));
            return Dispatch::Done;
        }
    };

    let live_list = match with_shutdown(
        shutdown_rx,
        conn.rpc_client.session_list(&SessionListParams {
            include_exited: true,
        }),
    )
    .await
    {
        Err(()) => return Dispatch::Shutdown,
        Ok(Ok(listed)) => listed.sessions,
        Ok(Err(err)) if is_connection_broken(&err) => {
            return Dispatch::Disconnected(Some(BackendCommand::ReviveSession { session_id }));
        }
        Ok(Err(_)) => Vec::new(),
    };

    // If the exited record still lingers in the daemon, remove it so the revived session can
    // cleanly reclaim its original name.
    if let Some(exited) = live_list
        .iter()
        .find(|s| s.id == record.id && s.process.is_exited())
    {
        let _ = with_shutdown(
            shutdown_rx,
            conn.rpc_client.session_remove(&SessionRemoveParams {
                target: exited.id.to_string(),
                force: false,
            }),
        )
        .await;
    }

    // If a different live session already holds `record.name`, avoid a duplicate-name spawn error.
    let new_name = record.name.as_ref().and_then(|orig| {
        let name_taken_by_running = live_list
            .iter()
            .any(|s| s.name.as_deref() == Some(orig.as_str()) && !s.process.is_exited());
        if name_taken_by_running {
            Some(format!("{orig}-revived"))
        } else {
            None
        }
    });

    let registry = AgentRegistry::load_default();
    let spec = build_revive_spawn_params(&record, &registry, new_name, None, None);

    match with_shutdown(
        shutdown_rx,
        conn.rpc_client.session_spawn(&spec.spawn_params),
    )
    .await
    {
        Err(()) => Dispatch::Shutdown,
        Ok(Ok(spawned)) => {
            if let Some(ref tid) = record.meta.team_id
                && let Ok(store) = TeamStore::open(&config.paths)
                && store.load(tid).ok().flatten().is_some()
            {
                let _ = store.replace_member(tid, &record.id, spawned.session.id.clone(), true);
            }
            let label = spawned
                .session
                .name
                .clone()
                .unwrap_or_else(|| spawned.session.id.to_string());
            let mode = if spec.used_native_hash {
                "native hash"
            } else {
                "command"
            };
            let _ = event_tx.send(BackendEvent::Banner(format!("Revived {label} ({mode})")));
            spawn_refresh_history(config.paths.clone(), event_tx.clone());
            Dispatch::Done
        }
        Ok(Err(err)) if is_connection_broken(&err) => {
            Dispatch::Disconnected(Some(BackendCommand::ReviveSession { session_id }))
        }
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive failed: {err}")));
            Dispatch::Done
        }
    }
}

async fn handle_revive_team(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    conn: &mut ConnectedSession,
    team_id: String,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    let paths = config.paths.clone();
    let team_lookup = team_id.clone();
    let loaded = tokio::task::spawn_blocking(move || {
        let store = TeamStore::open(&paths)?;
        let team = store.find_team(&team_lookup)?;
        let scan = scan_records(&paths.state_dir)?;
        Ok::<(TeamRecord, Vec<SessionRecord>), CoreError>((team, scan.records))
    })
    .await;

    let (team, persisted) = match loaded {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive team failed: {err}")));
            return Dispatch::Done;
        }
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive team failed: {err}")));
            return Dispatch::Done;
        }
    };

    let live_sessions = match with_shutdown(
        shutdown_rx,
        conn.rpc_client.session_list(&SessionListParams {
            include_exited: true,
        }),
    )
    .await
    {
        Err(()) => return Dispatch::Shutdown,
        Ok(Ok(res)) => res.sessions,
        Ok(Err(err)) if is_connection_broken(&err) => {
            return Dispatch::Disconnected(Some(BackendCommand::ReviveTeam { team_id }));
        }
        Ok(Err(err)) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive team failed: {err}")));
            return Dispatch::Done;
        }
    };

    let store = match TeamStore::open(&config.paths) {
        Ok(s) => s,
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!("Revive team failed: {err}")));
            return Dispatch::Done;
        }
    };

    let registry = AgentRegistry::load_default();
    let live_by_id: HashMap<&SessionId, &SessionInfo> =
        live_sessions.iter().map(|s| (&s.id, s)).collect();
    let record_by_id: HashMap<&SessionId, &SessionRecord> =
        persisted.iter().map(|r| (&r.id, r)).collect();

    // Order members: Lead first, then Workers in team order.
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

    let mut revived_count = 0usize;
    let mut skipped_count = 0usize;
    let mut id_remap: HashMap<SessionId, SessionId> = HashMap::new();
    let mut effective_lead_id: Option<SessionId> = team.lead_session_id.clone();

    for (old_id, is_lead) in ordered_members {
        if let Some(live) = live_by_id.get(&old_id)
            && live.process.is_running()
        {
            skipped_count += 1;
            continue;
        }

        let Some(record) = record_by_id.get(&old_id).copied() else {
            continue;
        };

        if let Some(exited) = live_by_id.get(&old_id)
            && exited.process.is_exited()
        {
            let _ = with_shutdown(
                shutdown_rx,
                conn.rpc_client.session_remove(&SessionRemoveParams {
                    target: old_id.to_string(),
                    force: false,
                }),
            )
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
            &registry,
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

        let spawned = match with_shutdown(
            shutdown_rx,
            conn.rpc_client.session_spawn(&spec.spawn_params),
        )
        .await
        {
            Err(()) => return Dispatch::Shutdown,
            Ok(Ok(res)) => res.session,
            Ok(Err(err)) if is_connection_broken(&err) => {
                return Dispatch::Disconnected(Some(BackendCommand::ReviveTeam { team_id }));
            }
            Ok(Err(err)) => {
                let _ = event_tx.send(BackendEvent::Banner(format!(
                    "Revive team {} partial error: {err}",
                    team.name
                )));
                continue;
            }
        };

        let _ = store.replace_member(&team.team_id, &old_id, spawned.id.clone(), is_lead);
        if is_lead {
            effective_lead_id = Some(spawned.id.clone());
        }
        id_remap.insert(old_id, spawned.id.clone());
        revived_count += 1;
    }

    let _ = event_tx.send(BackendEvent::Banner(format!(
        "Revived team {}: {revived_count} started ({skipped_count} running)",
        team.name
    )));
    spawn_refresh_history(config.paths.clone(), event_tx.clone());
    Dispatch::Done
}

fn archive_team(paths: &RuntimePaths, event_tx: &std_mpsc::Sender<BackendEvent>, team_id: &str) {
    let result = TeamStore::open(paths).and_then(|store| store.archive_team(team_id));
    match result {
        Ok(record) => {
            let _ = event_tx.send(BackendEvent::Banner(format!(
                "Closed team {} (last member exited)",
                record.name
            )));
            spawn_refresh_history(paths.clone(), event_tx.clone());
        }
        Err(err) => {
            let _ = event_tx.send(BackendEvent::Banner(format!(
                "Could not close team {team_id}: {err}"
            )));
        }
    }
}

struct PendingTeam {
    store: TeamStore,
    record: TeamRecord,
    is_new: bool,
    becomes_lead: bool,
    replaces: Option<SessionId>,
}

impl PendingTeam {
    fn add_member(self, session_id: SessionId) -> Result<TeamRecord, CoreError> {
        match &self.replaces {
            Some(old) => self
                .store
                .replace_member(&self.record.team_id, old, session_id, true),
            None => self
                .store
                .add_member(&self.record.team_id, session_id, self.becomes_lead),
        }
    }

    fn remove_empty_new_team(self) {
        let team_id = &self.record.team_id;
        if self.is_new
            && let Ok(Some(record)) = self.store.load(team_id)
            && record.member_session_ids.is_empty()
            && let Ok(path) = team_record_path(self.store.state_dir(), team_id)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn canonical_launch_dir(cwd: &str) -> Result<String, String> {
    let cwd = cwd.trim();
    if cwd.is_empty() {
        return Err("Choose a working folder.".into());
    }
    let path = if cwd == "~" || cwd.starts_with("~/") {
        let home = std::env::var_os("HOME").ok_or("Cannot expand ~ without a home folder.")?;
        PathBuf::from(home).join(cwd.strip_prefix("~/").unwrap_or(""))
    } else {
        PathBuf::from(cwd)
    };
    if !path.is_absolute() {
        return Err("Enter an absolute folder path.".into());
    }
    let resolved = path
        .canonicalize()
        .map_err(|err| format!("Cannot open {}: {err}", path.display()))?;
    if !resolved.is_dir() {
        return Err(format!("{} is a file. Choose a folder.", path.display()));
    }
    resolved
        .into_os_string()
        .into_string()
        .map_err(|_| "The working folder path must be valid UTF-8.".into())
}

fn inspect_launch_folder(
    paths: RuntimePaths,
    event_tx: std_mpsc::Sender<BackendEvent>,
    request_id: u64,
    cwd: String,
    preferred_team: Option<String>,
) {
    tokio::task::spawn_blocking(move || {
        let result = find_launch_folder(&paths, &cwd, preferred_team.as_deref());
        let _ = event_tx.send(BackendEvent::LaunchFolderInspected { request_id, result });
    });
}

fn find_launch_folder(
    paths: &RuntimePaths,
    cwd: &str,
    preferred_team: Option<&str>,
) -> Result<LaunchFolder, String> {
    let store = TeamStore::open(paths).map_err(|err| format!("Cannot open teams: {err}"))?;
    let preferred = preferred_team
        .map(|id| store.load(id))
        .transpose()
        .map_err(|err| format!("Cannot load team: {err}"))?
        .flatten()
        .filter(|team| !team.is_archived());
    let cwd = canonical_launch_dir(preferred.as_ref().map_or(cwd, |team| team.cwd.as_str()))?;
    let teams = store
        .list_teams(false)
        .map_err(|err| format!("Cannot load teams: {err}"))?
        .into_iter()
        .filter(|team| canonical_launch_dir(&team.cwd).is_ok_and(|team_cwd| team_cwd == cwd))
        .collect();
    Ok(LaunchFolder { cwd, teams })
}

async fn live_session_ids(conn: &mut ConnectedSession) -> Option<HashSet<String>> {
    let listed = conn
        .rpc_client
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
        .ok()?;
    Some(
        listed
            .sessions
            .into_iter()
            .filter(|session| !session.process.is_exited())
            .map(|session| session.id.as_str().to_owned())
            .collect(),
    )
}

fn joining_session_takes_lead(record: &TeamRecord, live: Option<&HashSet<String>>) -> bool {
    let Some(live) = live else {
        return false;
    };
    record
        .lead_session_id
        .as_ref()
        .is_none_or(|lead| !live.contains(lead.as_str()))
}

fn prepare_folder_launch(
    config: &AppBackendConfig,
    request: FolderLaunch,
    live: &Option<HashSet<String>>,
) -> Result<(SessionSpawnParams, Option<PendingTeam>), String> {
    let cwd = canonical_launch_dir(&request.cwd)?;
    let mut params = SessionSpawnParams {
        cwd: Some(cwd.clone()),
        name: request.name,
        command: request.command,
        agent_kind: request.agent_kind,
        ..Default::default()
    };
    if let Some(extras) = &request.extras {
        extras.apply_to_lead(&mut params);
    }
    let launcher_path = config.daemon_env.get("PATH").map(String::as_str);
    resolve_adapter_executable(&mut params, &cwd, launcher_path)?;
    if request.destination == LaunchDestination::Standalone {
        return Ok((params, None));
    }

    let store = TeamStore::open(&config.paths).map_err(|err| err.to_string())?;
    let (record, is_new) = match request.destination {
        LaunchDestination::NewTeam(name) => (
            store
                .create_team(&name, &cwd, None, None)
                .map_err(|err| err.to_string())?,
            true,
        ),
        LaunchDestination::ExistingTeam(id) => {
            let team = store
                .load(&id)
                .map_err(|err| err.to_string())?
                .filter(|team| !team.is_archived())
                .ok_or_else(|| format!("Team {id} is unavailable."))?;
            if canonical_launch_dir(&team.cwd)? != cwd {
                return Err(format!("Team {} now uses a different folder.", team.name));
            }
            (team, false)
        }
        LaunchDestination::Standalone => unreachable!("standalone launch was already prepared"),
    };
    let becomes_lead = is_new || joining_session_takes_lead(&record, live.as_ref());
    params.team_id = Some(record.team_id.clone());
    params.team_name = Some(record.name.clone());
    params.role = Some(if becomes_lead {
        TeamRole::Lead
    } else {
        TeamRole::Worker
    });
    params.parent_session_id = if becomes_lead {
        None
    } else {
        record.lead_session_id.clone()
    };
    Ok((
        params,
        Some(PendingTeam {
            store,
            record,
            is_new,
            becomes_lead,
            replaces: None,
        }),
    ))
}

pub(crate) fn resolve_adapter_executable(
    params: &mut SessionSpawnParams,
    cwd: &str,
    launcher_path: Option<&str>,
) -> Result<(), String> {
    let Some(kind) = params.agent_kind.as_ref() else {
        return Ok(());
    };
    let Some(binary) = params.command.first_mut() else {
        return Ok(());
    };
    if kind == &AgentKind::Shell || Path::new(binary).file_name() != Some(binary.as_str().as_ref())
    {
        return Ok(());
    }

    // Use the user's login PATH even when the daemon was started earlier by another client.
    if let Some(path) = launcher_path
        && let Some(executable) = crate::launch::find_executable(path, binary.as_str())
            .and_then(|candidate| candidate.into_os_string().into_string().ok())
    {
        *binary = executable;
        params.env.insert("PATH".into(), path.to_owned());
    } else if Path::new(cwd).join(binary.as_str()).exists() {
        // portable-pty checks cwd before PATH for relative executables.
        return Err(format!(
            "{binary} was not found on the login PATH. Use Custom Command to launch an executable from this folder."
        ));
    }
    Ok(())
}

fn pane_spawn_failed(event_tx: &std_mpsc::Sender<BackendEvent>, pane_id: PaneId, message: String) {
    let _ = event_tx.send(BackendEvent::PaneSpawnFailed { pane_id, message });
}

fn spawn_refresh_history(paths: RuntimePaths, event_tx: std_mpsc::Sender<BackendEvent>) {
    tokio::spawn(async move {
        let loaded = tokio::task::spawn_blocking(move || {
            let sessions = scan_records(&paths.state_dir)
                .map(|scan| scan.records)
                .unwrap_or_default();
            let teams = TeamStore::open(&paths)
                .and_then(|store| store.list_teams(true))
                .unwrap_or_default();
            (sessions, teams)
        })
        .await;

        if let Ok((sessions, teams)) = loaded {
            let _ = event_tx.send(BackendEvent::HistoryLoaded { sessions, teams });
        }
    });
}

fn spawn_read_output(
    paths: RuntimePaths,
    event_tx: std_mpsc::Sender<BackendEvent>,
    request_id: u64,
    target: String,
    lines: usize,
) {
    tokio::spawn(async move {
        let params = SessionReadParams {
            target: target.clone(),
            lines: Some(lines),
            raw: false,
        };
        let result = match DaemonClient::connect(&paths.socket_path).await {
            Ok(mut client) => client
                .session_read(&params)
                .await
                .map(|read| read.content)
                .map_err(|err| err.to_string()),
            Err(err) => Err(format!("cannot reach the wells daemon: {err}")),
        };
        let _ = event_tx.send(BackendEvent::OutputLoaded {
            request_id,
            target,
            result,
        });
    });
}

fn spawn_refresh_inspector(
    paths: RuntimePaths,
    session_id: String,
    cwd: String,
    event_tx: std_mpsc::Sender<BackendEvent>,
) {
    tokio::spawn(async move {
        let loaded = tokio::task::spawn_blocking(move || {
            let sid = SessionId::new(&session_id);
            let record = record_path(&paths.state_dir, &sid)
                .ok()
                .and_then(|p| read_json::<SessionRecord>(&p).ok().flatten());

            let (timeline, persisted_hash) = match record {
                Some(rec) => {
                    let mut entries: Vec<TimelineEntry> =
                        rec.events.iter().map(TimelineEntry::from_audit).collect();
                    if entries.len() > MAX_INSPECTOR_TIMELINE {
                        let start = entries.len() - MAX_INSPECTOR_TIMELINE;
                        entries = entries.split_off(start);
                    }
                    (entries, rec.meta.agent_session_hash)
                }
                None => (Vec::new(), None),
            };

            let git = inspect_git_summary(Path::new(&cwd));

            InspectorData {
                session_id,
                git,
                timeline,
                persisted_hash,
            }
        })
        .await;

        if let Ok(data) = loaded {
            let _ = event_tx.send(BackendEvent::InspectorLoaded(data));
        }
    });
}

fn inspect_git_summary(cwd: &Path) -> Option<GitSummary> {
    if !cwd.is_dir() {
        return None;
    }
    let short_status = git_status_short(cwd)?;
    let branch = git_current_branch(cwd);
    let dirty_count = short_status
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    Some(GitSummary {
        branch,
        dirty_count,
        short_status,
        is_git_repo: true,
    })
}

fn git_current_branch(cwd: &Path) -> Option<String> {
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
    let output = cmd
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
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
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &HashMap<PaneId, (u16, u16)>,
    active_panes: &mut HashMap<PaneId, ActivePane>,
    reattach_budget: &mut HashMap<PaneId, u8>,
    next_gen: &mut u64,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Dispatch {
    match pane_msg {
        PaneStreamMsg::Snapshot {
            pane_id,
            generation,
            session_id,
            bytes,
            scrollback_lines,
        } => {
            if is_current_generation(active_panes, pane_id, generation) {
                reattach_budget.insert(pane_id, REATTACH_BUDGET);
                let _ = event_tx.send(BackendEvent::PaneSnapshot {
                    pane_id,
                    session_id,
                    bytes,
                    scrollback_lines,
                });
            }
            Dispatch::Done
        }
        PaneStreamMsg::Output {
            pane_id,
            generation,
            session_id,
            bytes,
        } => {
            if is_current_generation(active_panes, pane_id, generation) {
                let _ = event_tx.send(BackendEvent::PaneOutput {
                    pane_id,
                    session_id,
                    bytes,
                });
            }
            Dispatch::Done
        }
        PaneStreamMsg::Closed {
            pane_id,
            generation,
            session_id,
            error,
        } => {
            if !is_current_generation(active_panes, pane_id, generation) {
                return Dispatch::Done;
            }
            active_panes.remove(&pane_id);
            let _ = event_tx.send(BackendEvent::PaneDetached {
                pane_id,
                session_id,
            });
            if !error {
                return Dispatch::Done;
            }
            let Some(target) = desired_panes.get(&pane_id).cloned() else {
                return Dispatch::Done;
            };
            let budget = reattach_budget.entry(pane_id).or_insert(REATTACH_BUDGET);
            if *budget == 0 {
                let _ = event_tx.send(BackendEvent::AttachFailed {
                    pane_id,
                    target,
                    message: "Attach stream failed".to_owned(),
                });
                return Dispatch::Done;
            }
            *budget -= 1;
            let (cols, rows) = pane_sizes
                .get(&pane_id)
                .copied()
                .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
            match with_shutdown(
                shutdown_rx,
                attach_pane(
                    &config.paths,
                    pane_id,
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
                        pane_id,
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
    pane_id: PaneId,
    target: &str,
    cols: u16,
    rows: u16,
    next_gen: &mut u64,
    active_panes: &mut HashMap<PaneId, ActivePane>,
    pane_tx: &tokio_mpsc::UnboundedSender<PaneStreamMsg>,
) -> Result<(), CoreError> {
    let mut client = DaemonClient::connect(&paths.socket_path).await?;
    let scrollback_lines = match client
        .session_read(&SessionReadParams {
            target: target.to_owned(),
            lines: Some(TERMINAL_SCROLLBACK_LINES),
            raw: false,
        })
        .await
    {
        Ok(res) if !res.content.is_empty() => res.content.split('\n').map(str::to_owned).collect(),
        Ok(_) => Vec::new(),
        Err(err) => {
            if is_connection_broken(&err) {
                client = DaemonClient::connect(&paths.socket_path).await?;
            }
            Vec::new()
        }
    };
    let attach = client
        .session_attach(&SessionAttachParams {
            target: target.to_owned(),
            cols,
            rows,
        })
        .await?;
    if let Some(prev) = active_panes.remove(&pane_id) {
        prev.reader_task.abort();
    }
    let (info, mut reader, writer) = attach.split();
    let session_id = info.session.id.clone();

    let generation = *next_gen;
    *next_gen = next_gen.wrapping_add(1).max(1);

    let tx = pane_tx.clone();
    let reader_session_id = session_id.clone();
    let mut pending_scrollback = Some(scrollback_lines);
    let reader_task = tokio::spawn(async move {
        loop {
            match reader.next_event().await {
                Ok(AttachEvent::Snapshot(snap)) => {
                    let scrollback_lines = pending_scrollback.take().unwrap_or_default();
                    if tx
                        .send(PaneStreamMsg::Snapshot {
                            pane_id,
                            generation,
                            session_id: reader_session_id.clone(),
                            bytes: snap.data,
                            scrollback_lines,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(AttachEvent::Output(bytes)) => {
                    if tx
                        .send(PaneStreamMsg::Output {
                            pane_id,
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
                        pane_id,
                        generation,
                        session_id: reader_session_id,
                        error: false,
                    });
                    break;
                }
                Err(_) => {
                    let _ = tx.send(PaneStreamMsg::Closed {
                        pane_id,
                        generation,
                        session_id: reader_session_id,
                        error: true,
                    });
                    break;
                }
            }
        }
    });

    active_panes.insert(
        pane_id,
        ActivePane {
            generation,
            session_id,
            writer,
            reader_task,
        },
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn wait_offline(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    delay: Duration,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<BackendCommand>,
    shutdown_rx: &mut watch::Receiver<bool>,
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &mut HashMap<PaneId, (u16, u16)>,
    queued: &mut VecDeque<BackendCommand>,
) -> bool {
    if shutdown_requested(shutdown_rx) {
        return false;
    }
    let paths = &config.paths;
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
                    Some(BackendCommand::RefreshHistory) => {
                        spawn_refresh_history(paths.clone(), event_tx.clone());
                    }
                    Some(BackendCommand::RefreshInspector { session_id, cwd }) => {
                        spawn_refresh_inspector(paths.clone(), session_id, cwd, event_tx.clone());
                    }
                    Some(BackendCommand::ReadOutput { request_id, target, lines }) => {
                        spawn_read_output(paths.clone(), event_tx.clone(), request_id, target, lines);
                    }
                    Some(BackendCommand::ArchiveTeam { team_id }) => {
                        archive_team(paths, event_tx, &team_id);
                    }
                    Some(BackendCommand::InspectLaunchFolder { request_id, cwd, preferred_team }) => {
                        inspect_launch_folder(paths.clone(), event_tx.clone(), request_id, cwd, preferred_team);
                    }
                    Some(cmd) => accept_offline(cmd, config, event_tx, desired_panes, pane_sizes, queued),
                }
            }
        }
    }
}

fn accept_offline(
    cmd: BackendCommand,
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &mut HashMap<PaneId, (u16, u16)>,
    queued: &mut VecDeque<BackendCommand>,
) {
    match offline_action(&cmd, config.link_kind()) {
        OfflineAction::TrackPane => track_offline_pane(cmd, desired_panes, pane_sizes),
        OfflineAction::Queue => queued.push_back(cmd),
        OfflineAction::DropInput => {
            let _ = event_tx.send(BackendEvent::InputDropped {
                pane_id: input_pane(&cmd),
                message: dropped_input_message(&config.scope()),
            });
        }
        OfflineAction::FailSpawn => {
            if let Some(pane_id) = spawn_pane(&cmd) {
                pane_spawn_failed(event_tx, pane_id, offline_spawn_message(&config.scope()));
            }
        }
        OfflineAction::Ignore => {}
    }
}

fn track_offline_pane(
    cmd: BackendCommand,
    desired_panes: &mut HashMap<PaneId, String>,
    pane_sizes: &mut HashMap<PaneId, (u16, u16)>,
) {
    match cmd {
        BackendCommand::AttachPane { pane_id, target } => {
            desired_panes.insert(pane_id, target);
        }
        BackendCommand::DetachPane { pane_id } => {
            desired_panes.remove(&pane_id);
            pane_sizes.remove(&pane_id);
        }
        BackendCommand::Resize {
            pane_id,
            cols,
            rows,
        } if cols > 0 && rows > 0 => {
            pane_sizes.insert(pane_id, (cols, rows));
        }
        _ => {}
    }
}

fn input_pane(cmd: &BackendCommand) -> Option<PaneId> {
    match cmd {
        BackendCommand::SendRawInput { pane_id, .. } => Some(*pane_id),
        _ => None,
    }
}

fn spawn_pane(cmd: &BackendCommand) -> Option<PaneId> {
    match cmd {
        BackendCommand::SpawnIntoPane { pane_id, .. }
        | BackendCommand::LaunchIntoPane { pane_id, .. }
        | BackendCommand::ResumeIntoPane { pane_id, .. } => Some(*pane_id),
        _ => None,
    }
}

fn requeue_after_disconnect(
    pending: Option<BackendCommand>,
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    queued: &mut VecDeque<BackendCommand>,
) {
    let Some(cmd) = pending else {
        return;
    };
    if may_replay_after_disconnect(&cmd, config.link_kind()) {
        queued.push_front(cmd);
        return;
    }
    if let Some(pane_id) = spawn_pane(&cmd) {
        pane_spawn_failed(
            event_tx,
            pane_id,
            format!(
                "Connection to {} dropped while starting the session. Check the session list \
                 before trying again.",
                config.scope()
            ),
        );
        return;
    }
    let _ = event_tx.send(BackendEvent::InputDropped {
        pane_id: input_pane(&cmd),
        message: format!(
            "{} It may not have been delivered.",
            dropped_input_message(&config.scope())
        ),
    });
}

async fn connect_link(
    config: &AppBackendConfig,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) -> Result<ConnectedSession, CoreError> {
    let Some(remote) = &config.remote else {
        return connect_daemon(&config.paths).await;
    };
    let checked = match prepare_remote_link(remote).await {
        Ok(()) => probe_remote_protocol(config, remote.alias()).await,
        Err(message) => Err(message),
    };
    if let Err(message) = checked {
        let _ = event_tx.send(BackendEvent::LinkFailed(message.clone()));
        return Err(CoreError::Io(std::io::Error::other(message)));
    }
    connect_daemon(&config.paths).await.inspect_err(|err| {
        let _ = event_tx.send(BackendEvent::LinkFailed(format!(
            "Cannot reach the wells daemon on {}: {err}",
            remote.alias()
        )));
    })
}

/// Refuses a remote daemon with another wire protocol before any session RPC is sent.
async fn probe_remote_protocol(config: &AppBackendConfig, alias: &str) -> Result<(), String> {
    let mut client = DaemonClient::connect(&config.paths.socket_path)
        .await
        .map_err(|err| format!("Cannot reach the wells daemon on {alias}: {err}"))?;
    let status = client
        .status()
        .await
        .map_err(|err| format!("{alias} did not answer server.status: {err}"))?;
    check_remote_protocol(alias, &status)
}

/// Daemon build warning shown once connected.
async fn verify_link(
    config: &AppBackendConfig,
    conn: &mut ConnectedSession,
) -> Result<Option<String>, String> {
    let Ok(status) = conn.rpc_client.status().await else {
        return Ok(None);
    };
    let warning = crate::daemon_version::daemon_version_warning(&status);
    Ok(match &config.remote {
        Some(remote) => {
            check_remote_protocol(remote.alias(), &status)?;
            warning.map(|w| format!("{}: {w}", remote.alias()))
        }
        None => warning,
    })
}

fn is_current_generation(
    active_panes: &HashMap<PaneId, ActivePane>,
    pane_id: PaneId,
    gen_id: u64,
) -> bool {
    active_panes
        .get(&pane_id)
        .is_some_and(|active| active.generation == gen_id)
}

fn teardown_all_panes(active_panes: &mut HashMap<PaneId, ActivePane>) {
    for (_, active) in active_panes.drain() {
        active.reader_task.abort();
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

    fn team_with_lead(lead: Option<&str>) -> TeamRecord {
        TeamRecord {
            schema_version: 1,
            team_id: "wells-123456".to_owned(),
            name: "wells".to_owned(),
            lead_session_id: lead.map(SessionId::new),
            member_session_ids: lead.map(SessionId::new).into_iter().collect(),
            cwd: "/tmp/repo".to_owned(),
            created_at_ms: 0,
            archived_at_ms: None,
            notes: None,
        }
    }

    fn live(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn joining_takes_lead_only_when_recorded_lead_is_not_running() {
        let running = live(&["lead0001", "work0001"]);
        assert!(!joining_session_takes_lead(
            &team_with_lead(Some("lead0001")),
            Some(&running)
        ));
        assert!(joining_session_takes_lead(
            &team_with_lead(Some("dead0001")),
            Some(&running)
        ));
        assert!(joining_session_takes_lead(
            &team_with_lead(None),
            Some(&running)
        ));
    }

    #[test]
    fn joining_keeps_worker_role_when_live_sessions_are_unknown() {
        assert!(!joining_session_takes_lead(
            &team_with_lead(Some("dead0001")),
            None
        ));
        assert!(!joining_session_takes_lead(&team_with_lead(None), None));
    }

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
    fn offline_queue_keeps_spawns_kills_and_panes_but_drops_input() {
        let config = AppBackendConfig::new(RuntimePaths {
            socket_path: PathBuf::from("/tmp/wells-test.sock"),
            pid_path: PathBuf::from("/tmp/wells-test.pid"),
            state_dir: PathBuf::from("/tmp/wells-test-state"),
            log_dir: PathBuf::from("/tmp/wells-test-log"),
        });
        let (event_tx, event_rx) = std_mpsc::channel();
        let mut desired: HashMap<PaneId, String> = HashMap::new();
        let mut sizes: HashMap<PaneId, (u16, u16)> = HashMap::new();
        let mut queued = VecDeque::new();
        accept_offline(
            BackendCommand::Spawn {
                name: Some("q".into()),
                command: vec!["sleep".into()],
                cols: 80,
                rows: 24,
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::SpawnIntoPane {
                pane_id: PaneId(7),
                name: Some("split-q".into()),
                command: Vec::new(),
                cwd: Some("/tmp".into()),
                cols: 90,
                rows: 30,
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Kill { target: "q".into() },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::SendText {
                target: "q".into(),
                text: "hi".into(),
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::QuickReply {
                target: "q".into(),
                text: "y".into(),
                no_enter: false,
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::ReviveTeam {
                team_id: "t-1".into(),
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Refresh,
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::Resize {
                pane_id: PaneId(12),
                cols: 100,
                rows: 40,
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::AttachPane {
                pane_id: PaneId(9),
                target: "s-9".into(),
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        accept_offline(
            BackendCommand::SendRawInput {
                pane_id: PaneId(9),
                bytes: b"ls\r".to_vec(),
            },
            &config,
            &event_tx,
            &mut desired,
            &mut sizes,
            &mut queued,
        );
        assert_eq!(queued.len(), 5);
        assert!(queued.iter().all(|cmd| !matches!(
            cmd,
            BackendCommand::SendText { .. }
                | BackendCommand::QuickReply { .. }
                | BackendCommand::SendRawInput { .. }
        )));
        let dropped: Vec<_> = event_rx
            .try_iter()
            .filter_map(|ev| match ev {
                BackendEvent::InputDropped { pane_id, message } => Some((pane_id, message)),
                _ => None,
            })
            .collect();
        assert_eq!(dropped.len(), 3);
        assert_eq!(dropped[2].0, Some(PaneId(9)));
        assert!(dropped.iter().all(|(_, m)| m.contains("never replayed")));
        assert_eq!(sizes.get(&PaneId(12)), Some(&(100, 40)));
        assert_eq!(desired.get(&PaneId(9)).map(String::as_str), Some("s-9"));
    }

    fn test_paths() -> RuntimePaths {
        RuntimePaths {
            socket_path: PathBuf::from("/tmp/wells-f44.sock"),
            pid_path: PathBuf::from("/tmp/wells-f44.pid"),
            state_dir: PathBuf::from("/tmp/wells-f44-state"),
            log_dir: PathBuf::from("/tmp/wells-f44-log"),
        }
    }

    fn remote_config() -> AppBackendConfig {
        let machine = wells_core::MachineConfig::new(
            "dev@gpu.example",
            Some("gpu"),
            None,
            None,
            PathBuf::from("/tmp/m-gpu-f44.sock"),
        )
        .expect("machine config");
        AppBackendConfig::for_remote(RemoteLinkConfig::new(
            machine,
            test_paths(),
            PathBuf::from("wells"),
        ))
    }

    #[test]
    fn remote_config_targets_forwarded_socket_without_autostart() {
        let config = remote_config();
        assert_eq!(
            config.paths.socket_path,
            PathBuf::from("/tmp/m-gpu-f44.sock")
        );
        assert!(!config.autostart_daemon);
        assert_eq!(config.link_kind(), LinkKind::Remote);
        assert_eq!(config.scope(), MachineScope::remote("gpu"));
        assert_eq!(
            AppBackendConfig::new(test_paths()).scope(),
            MachineScope::Local
        );
    }

    #[test]
    fn remote_offline_spawn_fails_fast_with_machine_name() {
        let config = remote_config();
        let (event_tx, event_rx) = std_mpsc::channel();
        let mut queued = VecDeque::new();
        accept_offline(
            BackendCommand::SpawnIntoPane {
                pane_id: PaneId(3),
                name: None,
                command: Vec::new(),
                cwd: None,
                cols: 80,
                rows: 24,
            },
            &config,
            &event_tx,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut queued,
        );
        assert!(queued.is_empty());
        match event_rx.try_recv().expect("spawn failure event") {
            BackendEvent::PaneSpawnFailed { pane_id, message } => {
                assert_eq!(pane_id, PaneId(3));
                assert!(message.contains("gpu is disconnected"));
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn broken_input_rpc_is_reported_not_requeued() {
        let config = AppBackendConfig::new(test_paths());
        let (event_tx, event_rx) = std_mpsc::channel();
        let mut queued = VecDeque::new();
        requeue_after_disconnect(
            Some(BackendCommand::SendText {
                target: "w".into(),
                text: "deploy".into(),
            }),
            &config,
            &event_tx,
            &mut queued,
        );
        requeue_after_disconnect(
            Some(BackendCommand::Kill { target: "w".into() }),
            &config,
            &event_tx,
            &mut queued,
        );
        assert_eq!(queued.len(), 1);
        assert!(matches!(queued[0], BackendCommand::Kill { .. }));
        match event_rx.try_recv().expect("dropped event") {
            BackendEvent::InputDropped { message, .. } => {
                assert!(message.contains("may not have been delivered"));
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn broken_remote_spawn_reports_failure_instead_of_respawning() {
        let config = remote_config();
        let (event_tx, event_rx) = std_mpsc::channel();
        let mut queued = VecDeque::new();
        requeue_after_disconnect(
            Some(BackendCommand::SpawnIntoPane {
                pane_id: PaneId(4),
                name: None,
                command: Vec::new(),
                cwd: None,
                cols: 80,
                rows: 24,
            }),
            &config,
            &event_tx,
            &mut queued,
        );
        assert!(queued.is_empty());
        assert!(matches!(
            event_rx.try_recv(),
            Ok(BackendEvent::PaneSpawnFailed {
                pane_id: PaneId(4),
                ..
            })
        ));
    }
}

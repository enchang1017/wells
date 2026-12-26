//! Concurrent macOS Unix Domain Socket JSON-RPC 2.0 daemon server and request router.

use std::fs;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinSet;
use wells_protocol::collab::ALL_COLLAB_METHODS;
use wells_protocol::{
    DaemonEvent, EventsNotification, EventsSubscribeParams, EventsSubscribeResult, JsonRpcError,
    JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, LayoutGetParams,
    LayoutUpdateParams, LayoutWatchParams, PROTOCOL_VERSION, ServerPingParams, ServerPingResult,
    ServerShutdownParams, ServerShutdownResult, ServerStatusParams, ServerStatusResult,
    SessionAdoptParams, SessionAttachParams, SessionAttachResult, SessionDeliverCancelParams,
    SessionDeliverParams, SessionGetParams, SessionId, SessionInputNotification, SessionKillParams,
    SessionLabelParams, SessionListParams, SessionOutputNotification, SessionParentNotifyParams,
    SessionPreserveParams, SessionQuickReplyParams, SessionReadParams, SessionRecoverParams,
    SessionRemoveParams, SessionReportParams, SessionResizeParams, SessionSendParams,
    SessionSpawnParams, SessionSuperviseCancelParams, SessionSuperviseParams,
    SessionUpdateMetaParams, SessionWaitParams, decode_ndjson_line, encode_ndjson_line, method,
    notification,
};

use crate::client::{probe_daemon, probe_ping};
use crate::collab::{
    CollabReply, CollabService, FollowSpec, PeerIdentity, spawn_collab_listener,
    stream_collab_events,
};
use crate::error::CoreError;
use crate::handshake::BINARY_VERSION;
use crate::layout_store::LayoutStore;
use crate::logrotate::{DEFAULT_LOG_ROTATE_INTERVAL, LogRotationPolicy, spawn_log_rotation_task};
use crate::notify::{MacOsNotifier, NotificationConfig, NotificationDispatcher, Notifier};
use crate::paths::{RuntimePaths, validate_socket_path};
use crate::persist::SessionStore;
use crate::pid::{
    PidStatus, inspect_pid_file, read_pid_file, remove_pid_file, remove_pid_file_if_matches,
    write_pid_file,
};
use crate::session::{
    AttachSession, SessionManager, codex_id_sweep_from_env, event_matches_filter,
    spawn_codex_id_sweep_task,
};
use crate::stuck::{stuck_threshold_from_env, sweep_interval_for_threshold};
use crate::supervision::ParentNotificationDispatcher;
use crate::team::TeamStore;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Result of routing a single NDJSON line through [`DaemonState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchOutcome {
    /// Optional JSON-RPC 2.0 response frame to write back to the caller (`None` for notifications).
    pub response: Option<JsonRpcResponse>,
    /// `true` when `server.shutdown` was accepted and the server must initiate graceful teardown
    /// *after* flushing `response` to the client.
    pub trigger_shutdown: bool,
}

/// Handle allowing external callers or signal listeners to trigger graceful daemon shutdown.
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    tx: watch::Sender<bool>,
}

impl ShutdownHandle {
    /// Signals the daemon accept loop and active connections to shut down cleanly.
    pub fn trigger(&self) {
        let _ = self.tx.send(true);
    }
}

/// Internal state attached to a connection when `events.subscribe` upgrades it into a live stream.
struct EventStreamSpec {
    rx: broadcast::Receiver<DaemonEvent>,
    target_filter: Option<SessionId>,
}

/// Connection protocol upgrade initiated by `events.subscribe` or `session.attach`.
enum ConnectionUpgrade {
    Events(EventStreamSpec),
    Attach(Box<AttachSession>),
    Collab(FollowSpec),
}

/// Shared runtime state backing the JSON-RPC 2.0 dispatcher.
pub struct DaemonState {
    started_at: Instant,
    pid: u32,
    socket_path: PathBuf,
    server_version: String,
    sessions: Arc<SessionManager>,
    team_store: Option<TeamStore>,
    collab: Option<Arc<CollabService>>,
    layout: Arc<LayoutStore>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_force: AtomicBool,
}

impl DaemonState {
    /// Constructs new daemon state paired with a shutdown receiver.
    pub fn new(
        socket_path: PathBuf,
        pid: u32,
        server_version: impl Into<String>,
    ) -> (Self, watch::Receiver<bool>) {
        Self::with_session_store(socket_path, pid, server_version, None)
    }

    /// Constructs daemon state whose sessions persist metadata and audit events to `store`.
    pub fn with_session_store(
        socket_path: PathBuf,
        pid: u32,
        server_version: impl Into<String>,
        store: Option<Arc<SessionStore>>,
    ) -> (Self, watch::Receiver<bool>) {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let team_store = store
            .as_ref()
            .and_then(|store| TeamStore::open_at(store.state_dir()).ok());
        let layout = Arc::new(open_layout_store(store.as_deref()));
        let state_dir = store.as_ref().map(|store| store.state_dir().to_path_buf());
        let sessions = Arc::new(SessionManager::with_store(socket_path.clone(), store));
        let collab = state_dir.and_then(|dir| open_collab_service(&dir, &sessions));
        let state = Self {
            started_at: Instant::now(),
            pid,
            socket_path,
            server_version: server_version.into(),
            sessions,
            team_store,
            collab,
            layout,
            shutdown_tx,
            shutdown_force: AtomicBool::new(false),
        };
        (state, shutdown_rx)
    }

    /// Returns the managed PTY [`SessionManager`].
    pub fn sessions(&self) -> &SessionManager {
        &self.sessions
    }

    /// Records a freshly spawned session that carries a team ID as a member of that persisted
    /// team, so Revive Team sees every session started inside the team (ADR-0053).
    fn register_team_member(&self, session: &wells_protocol::SessionInfo) {
        let (Some(store), Some(team_id)) = (&self.team_store, session.meta.team_id.as_deref())
        else {
            return;
        };
        match store.load(team_id) {
            Ok(Some(team)) if team.member_session_ids.contains(&session.id) => {}
            Ok(Some(_)) => {
                if let Err(err) = store.add_member(team_id, session.id.clone(), false) {
                    eprintln!(
                        "wells: failed to add {} to team {team_id}: {err}",
                        session.id
                    );
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("wells: failed to load team {team_id}: {err}"),
        }
    }

    /// Returns a shared handle to the managed PTY [`SessionManager`].
    pub fn sessions_arc(&self) -> Arc<SessionManager> {
        Arc::clone(&self.sessions)
    }

    /// Returns the shared workspace layout store.
    pub fn layout(&self) -> &LayoutStore {
        &self.layout
    }

    /// Returns whether force-shutdown was requested via `server.shutdown`.
    pub fn shutdown_force(&self) -> bool {
        self.shutdown_force.load(Ordering::SeqCst)
    }

    /// Returns a cloneable handle that triggers graceful shutdown.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle {
            tx: self.shutdown_tx.clone(),
        }
    }

    /// Signals graceful daemon shutdown.
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    fn cancel_shutdown(&self) {
        self.shutdown_force.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(false);
    }

    /// Parses and dispatches a single NDJSON frame according to JSON-RPC 2.0 rules.
    pub async fn dispatch_line(&self, line: &str) -> DispatchOutcome {
        self.dispatch_line_internal(line, None).await.0
    }

    async fn dispatch_line_internal(
        &self,
        line: &str,
        peer: Option<PeerIdentity>,
    ) -> (DispatchOutcome, Option<ConnectionUpgrade>) {
        let message = match decode_ndjson_line(line) {
            Ok(msg) => msg,
            Err(err) => {
                return (
                    DispatchOutcome {
                        response: Some(JsonRpcResponse::err(None, err.to_jsonrpc_error())),
                        trigger_shutdown: false,
                    },
                    None,
                );
            }
        };

        match message {
            JsonRpcMessage::Request(req) => self.dispatch_request_internal(req, peer).await,
            JsonRpcMessage::Notification(_) => (
                DispatchOutcome {
                    response: None,
                    trigger_shutdown: false,
                },
                None,
            ),
            JsonRpcMessage::Response(resp) => (
                DispatchOutcome {
                    response: Some(JsonRpcResponse::err(
                        resp.id,
                        JsonRpcError::invalid_request(
                            "unexpected JSON-RPC response frame from client",
                        ),
                    )),
                    trigger_shutdown: false,
                },
                None,
            ),
        }
    }

    /// Dispatches a validated JSON-RPC 2.0 request.
    pub async fn dispatch_request(&self, req: JsonRpcRequest) -> DispatchOutcome {
        self.dispatch_request_internal(req, None).await.0
    }

    async fn dispatch_request_internal(
        &self,
        req: JsonRpcRequest,
        peer: Option<PeerIdentity>,
    ) -> (DispatchOutcome, Option<ConnectionUpgrade>) {
        let outcome = match req.method.as_str() {
            method::SERVER_PING => match req.parse_params::<ServerPingParams>() {
                Ok(_) => {
                    let result = ServerPingResult {
                        pong: true,
                        protocol_version: PROTOCOL_VERSION.to_owned(),
                        server_version: self.server_version.clone(),
                        timestamp_ms: current_unix_ms(),
                    };
                    typed_ok_outcome(req.id, &result, false)
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SERVER_STATUS => match req.parse_params::<ServerStatusParams>() {
                Ok(_) => {
                    let (session_count, running_session_count) = self.sessions.counts();
                    let result = ServerStatusResult {
                        protocol_version: PROTOCOL_VERSION.to_owned(),
                        server_version: self.server_version.clone(),
                        binary_version: self.server_version.clone(),
                        pid: self.pid,
                        uptime_ms: self.started_at.elapsed().as_millis() as u64,
                        session_count,
                        running_session_count,
                        socket_path: self.socket_path.to_string_lossy().into_owned(),
                    };
                    typed_ok_outcome(req.id, &result, false)
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SERVER_SHUTDOWN => match req.parse_params::<ServerShutdownParams>() {
                Ok(params) => {
                    if params.force {
                        self.shutdown_force.store(true, Ordering::SeqCst);
                    }
                    let result = ServerShutdownResult {
                        shutting_down: true,
                    };
                    typed_ok_outcome(req.id, &result, true)
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_SPAWN => match req.parse_params::<SessionSpawnParams>() {
                Ok(params) => match self
                    .sessions
                    .spawn(self.sessions.inherit_parent_team(params))
                {
                    Ok(result) => {
                        self.register_team_member(&result.session);
                        typed_ok_outcome(req.id, &result, false)
                    }
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_LIST => match req.parse_params::<SessionListParams>() {
                Ok(params) => {
                    let result = self.sessions.list(params);
                    typed_ok_outcome(req.id, &result, false)
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_GET => match req.parse_params::<SessionGetParams>() {
                Ok(params) => match self.sessions.get(&params.target) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_READ => match req.parse_params::<SessionReadParams>() {
                Ok(params) => match self.sessions.read(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_SEND => match req.parse_params::<SessionSendParams>() {
                Ok(params) => match self.sessions.send(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_DELIVER => match req.parse_params::<SessionDeliverParams>() {
                Ok(params) => match self.sessions.deliver(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_DELIVER_CANCEL => {
                match req.parse_params::<SessionDeliverCancelParams>() {
                    Ok(params) => match self.sessions.deliver_cancel(params) {
                        Ok(result) => typed_ok_outcome(req.id, &result, false),
                        Err(err) => error_outcome(req.id, err),
                    },
                    Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
                }
            }
            method::SESSION_RESIZE => match req.parse_params::<SessionResizeParams>() {
                Ok(params) => match self.sessions.resize(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_REPORT => match req.parse_params::<SessionReportParams>() {
                Ok(params) => match self.sessions.report(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_QUICK_REPLY => match req.parse_params::<SessionQuickReplyParams>() {
                Ok(params) => match self.sessions.quick_reply(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_UPDATE_META => match req.parse_params::<SessionUpdateMetaParams>() {
                Ok(params) => match self.sessions.update_meta(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_LABEL => match req.parse_params::<SessionLabelParams>() {
                Ok(params) => match self.sessions.update_labels(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_ADOPT => match req.parse_params::<SessionAdoptParams>() {
                Ok(params) => match &self.team_store {
                    Some(store) => match self.sessions.adopt_session(store, params) {
                        Ok(result) => typed_ok_outcome(req.id, &result, false),
                        Err(err) => error_outcome(req.id, err),
                    },
                    None => error_outcome(
                        req.id,
                        JsonRpcError::internal_error("team store is unavailable"),
                    ),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_WAIT => match req.parse_params::<SessionWaitParams>() {
                Ok(params) => match self.sessions.wait(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_SUPERVISE => match req.parse_params::<SessionSuperviseParams>() {
                Ok(params) => match self.sessions.supervise(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_SUPERVISE_CANCEL => {
                match req.parse_params::<SessionSuperviseCancelParams>() {
                    Ok(params) => match self.sessions.supervise_cancel(params).await {
                        Ok(result) => typed_ok_outcome(req.id, &result, false),
                        Err(err) => error_outcome(req.id, err),
                    },
                    Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
                }
            }
            method::SESSION_PARENT_NOTIFY => {
                match req.parse_params::<SessionParentNotifyParams>() {
                    Ok(params) => match self.sessions.parent_notify(params) {
                        Ok(result) => typed_ok_outcome(req.id, &result, false),
                        Err(err) => error_outcome(req.id, err),
                    },
                    Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
                }
            }
            method::SESSION_PRESERVE => match req.parse_params::<SessionPreserveParams>() {
                Ok(params) => match self.sessions.preserve(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_RECOVER => match req.parse_params::<SessionRecoverParams>() {
                Ok(params) => match self.sessions.recover(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_KILL => match req.parse_params::<SessionKillParams>() {
                Ok(params) => match self.sessions.kill(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_REMOVE => match req.parse_params::<SessionRemoveParams>() {
                Ok(params) => match self.sessions.remove(params).await {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::SESSION_ATTACH => match req.parse_params::<SessionAttachParams>() {
                Ok(params) => match self.sessions.attach(params) {
                    Ok(attach_session) => {
                        let result = SessionAttachResult {
                            session: attach_session.session.clone(),
                            cols: attach_session.cols,
                            rows: attach_session.rows,
                        };
                        return (
                            typed_ok_outcome(req.id, &result, false),
                            Some(ConnectionUpgrade::Attach(Box::new(attach_session))),
                        );
                    }
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::EVENTS_SUBSCRIBE => match req.parse_params::<EventsSubscribeParams>() {
                Ok(params) => {
                    // Subscribe before sending the ack response so events emitted immediately
                    // afterward are never missed.
                    let rx = self.sessions.subscribe_events();
                    let target_filter = match params.target {
                        Some(target) => match self.sessions.resolve_target(&target) {
                            Ok(id) => Some(id),
                            Err(err) => return (error_outcome(req.id, err), None),
                        },
                        None => None,
                    };
                    let result = EventsSubscribeResult { subscribed: true };
                    return (
                        typed_ok_outcome(req.id, &result, false),
                        Some(ConnectionUpgrade::Events(EventStreamSpec {
                            rx,
                            target_filter,
                        })),
                    );
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::LAYOUT_GET => match req.parse_params::<LayoutGetParams>() {
                Ok(_) => typed_ok_outcome(req.id, &self.layout.get(), false),
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::LAYOUT_UPDATE => match req.parse_params::<LayoutUpdateParams>() {
                Ok(params) => match self.layout.update(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            method::LAYOUT_WATCH => match req.parse_params::<LayoutWatchParams>() {
                Ok(params) => {
                    let result = self.layout.watch(params).await;
                    typed_ok_outcome(req.id, &result, false)
                }
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
            collab if ALL_COLLAB_METHODS.contains(&collab) => {
                return self.dispatch_collab(req, peer).await;
            }
            unknown => error_outcome(req.id, JsonRpcError::method_not_found(unknown)),
        };
        (outcome, None)
    }

    async fn dispatch_collab(
        &self,
        req: JsonRpcRequest,
        peer: Option<PeerIdentity>,
    ) -> (DispatchOutcome, Option<ConnectionUpgrade>) {
        let Some(collab) = &self.collab else {
            let err = JsonRpcError::internal_error("collaborator storage is unavailable");
            return (error_outcome(req.id, err), None);
        };
        match collab.handle(&req, peer).await {
            Ok(CollabReply::Value(value)) => (typed_ok_outcome(req.id, &value, false), None),
            Ok(CollabReply::Follow(value, spec)) => (
                typed_ok_outcome(req.id, &value, false),
                Some(ConnectionUpgrade::Collab(spec)),
            ),
            Err(err) => (error_outcome(req.id, err), None),
        }
    }

    fn spawn_collab_listener(
        &self,
        shutdown: watch::Receiver<bool>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        self.collab
            .as_ref()
            .map(|collab| spawn_collab_listener(Arc::clone(collab), shutdown))
    }
}

fn open_collab_service(
    state_dir: &std::path::Path,
    sessions: &Arc<SessionManager>,
) -> Option<Arc<CollabService>> {
    match CollabService::open(state_dir, Arc::clone(sessions)) {
        Ok(service) => Some(Arc::new(service)),
        Err(err) => {
            eprintln!("wells: collaborators disabled; cannot open {state_dir:?}: {err}");
            None
        }
    }
}

fn open_layout_store(store: Option<&SessionStore>) -> LayoutStore {
    let Some(store) = store else {
        return LayoutStore::in_memory();
    };
    match LayoutStore::open(store.state_dir()) {
        Ok(layout) => layout,
        Err(err) => {
            eprintln!(
                "wells: shared layout persistence disabled; cannot open {:?}: {err}",
                store.state_dir()
            );
            LayoutStore::in_memory()
        }
    }
}

fn typed_ok_outcome<R: serde::Serialize>(
    id: wells_protocol::RequestId,
    result: &R,
    trigger_shutdown: bool,
) -> DispatchOutcome {
    match JsonRpcResponse::typed_ok(id.clone(), result) {
        Ok(resp) => DispatchOutcome {
            response: Some(resp),
            trigger_shutdown,
        },
        Err(err) => DispatchOutcome {
            response: Some(JsonRpcResponse::err(
                Some(id),
                JsonRpcError::internal_error(err.to_string()),
            )),
            trigger_shutdown: false,
        },
    }
}

fn error_outcome(id: wells_protocol::RequestId, err: JsonRpcError) -> DispatchOutcome {
    DispatchOutcome {
        response: Some(JsonRpcResponse::err(Some(id), err)),
        trigger_shutdown: false,
    }
}

/// RAII cleanup guard ensuring socket and PID files created by this daemon are unlinked on exit.
struct SocketCleanupGuard {
    socket_path: PathBuf,
    pid_path: PathBuf,
    owned_pid: u32,
    armed: bool,
}

impl SocketCleanupGuard {
    fn new(socket_path: PathBuf, pid_path: PathBuf, owned_pid: u32) -> Self {
        Self {
            socket_path,
            pid_path,
            owned_pid,
            armed: true,
        }
    }

    fn cleanup_now(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let _ = remove_file_ignore_not_found(&self.socket_path);
        let _ = remove_pid_file_if_matches(&self.pid_path, self.owned_pid);
    }
}

impl Drop for SocketCleanupGuard {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

fn open_session_store(paths: &RuntimePaths) -> Option<Arc<SessionStore>> {
    match SessionStore::open(&paths.state_dir, current_unix_ms()) {
        Ok((store, reconciled)) => {
            if reconciled > 0 {
                eprintln!(
                    "wells: marked {reconciled} session record(s) from a previous daemon as lost"
                );
            }
            Some(Arc::new(store))
        }
        Err(err) => {
            eprintln!(
                "wells: session persistence disabled; cannot open {:?}: {err}",
                paths.state_dir
            );
            None
        }
    }
}

/// Bound Unix Domain Socket daemon server accepting concurrent JSON-RPC 2.0 clients.
pub struct DaemonServer {
    // `listener` is declared before `cleanup` so it is always dropped before files are unlinked.
    listener: UnixListener,
    paths: RuntimePaths,
    state: Arc<DaemonState>,
    shutdown_rx: watch::Receiver<bool>,
    notifications: NotificationDispatcher,
    stuck_threshold: Option<Duration>,
    cleanup: SocketCleanupGuard,
}

impl DaemonServer {
    /// Safely prepares directories, recovers stale sockets if dead, binds the Unix socket,
    /// writes the daemon PID file, and attaches the default macOS notification dispatcher
    /// configured from environment variables.
    pub async fn bind(paths: RuntimePaths) -> Result<Self, CoreError> {
        Self::bind_with_notifier(
            paths,
            NotificationConfig::from_env(),
            Arc::new(MacOsNotifier),
        )
        .await
    }

    /// Binds the daemon server with an explicit [`NotificationConfig`] and pluggable [`Notifier`].
    pub async fn bind_with_notifier(
        paths: RuntimePaths,
        notification_config: NotificationConfig,
        notifier: Arc<dyn Notifier>,
    ) -> Result<Self, CoreError> {
        validate_socket_path(&paths.socket_path)?;
        paths.ensure_dirs()?;

        prepare_socket_for_bind(&paths).await?;

        let listener = UnixListener::bind(&paths.socket_path)?;
        let _ = fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600));

        let pid = std::process::id();
        let cleanup =
            SocketCleanupGuard::new(paths.socket_path.clone(), paths.pid_path.clone(), pid);
        write_pid_file(&paths.pid_path, pid)?;

        let store = open_session_store(&paths);
        let (state, shutdown_rx) =
            DaemonState::with_session_store(paths.socket_path.clone(), pid, BINARY_VERSION, store);

        Ok(Self {
            listener,
            paths,
            state: Arc::new(state),
            shutdown_rx,
            notifications: NotificationDispatcher::new(notification_config, notifier),
            stuck_threshold: stuck_threshold_from_env(),
            cleanup,
        })
    }

    /// Overrides the silent-stuck detection threshold (`None` disables the background sweep).
    pub fn with_stuck_threshold(mut self, threshold: Option<Duration>) -> Self {
        self.stuck_threshold = threshold;
        self
    }

    /// Returns the resolved runtime paths for this server.
    pub fn paths(&self) -> &RuntimePaths {
        &self.paths
    }

    /// Returns a shared handle to the managed PTY [`SessionManager`].
    pub fn sessions(&self) -> Arc<SessionManager> {
        self.state.sessions_arc()
    }

    /// Returns a handle to trigger graceful shutdown programmatically.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.state.shutdown_handle()
    }

    /// Runs the accept loop until graceful shutdown is triggered via `server.shutdown`
    /// or [`ShutdownHandle::trigger`].
    pub async fn run(mut self) -> Result<(), CoreError> {
        // Automatically recover explicitly preserved sessions interrupted by a previous daemon
        // crash or restart before accepting client connections (F39, ADR-0023).
        self.state.sessions().recover_on_startup();
        let mut collab_task = self.state.spawn_collab_listener(self.shutdown_rx.clone());
        if let Some(collab) = &self.state.collab {
            collab.recover_after_restart();
        }

        let mut active_tasks: JoinSet<()> = JoinSet::new();
        let mut notification_task = self
            .notifications
            .spawn(self.state.sessions_arc(), self.shutdown_rx.clone());
        let mut parent_notify_task = ParentNotificationDispatcher::spawn(
            self.state.sessions_arc(),
            self.shutdown_rx.clone(),
        );
        let log_rotation_task = spawn_log_rotation_task(
            self.paths.daemon_log_path(),
            LogRotationPolicy::default(),
            DEFAULT_LOG_ROTATE_INTERVAL,
        );
        let mut stuck_sweep_task = self.stuck_threshold.map(|threshold| {
            spawn_stuck_sweep_task(
                self.state.sessions_arc(),
                threshold,
                self.shutdown_rx.clone(),
            )
        });
        let codex_id_task = codex_id_sweep_from_env()
            .map(|interval| spawn_codex_id_sweep_task(self.state.sessions_arc(), interval));

        loop {
            let mut sender_dropped = false;
            loop {
                tokio::select! {
                    biased;
                    changed = self.shutdown_rx.changed() => {
                        if changed.is_err() {
                            sender_dropped = true;
                            break;
                        }
                        if *self.shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = self.listener.accept() => {
                        match accept_res {
                            Ok((stream, _addr)) => {
                                let state = Arc::clone(&self.state);
                                let conn_shutdown = self.shutdown_rx.clone();
                                active_tasks.spawn(async move {
                                    handle_connection(stream, state, conn_shutdown).await;
                                });
                            }
                            Err(err) => {
                                eprintln!("wells-core: UnixListener accept error: {err}");
                            }
                        }
                    }
                }

                while active_tasks.try_join_next().is_some() {}
            }

            if !sender_dropped {
                let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
                    while active_tasks.join_next().await.is_some() {}
                })
                .await;
                active_tasks.abort_all();

                let force_shutdown = self.state.shutdown_force();
                if let Err(err) = self.state.sessions().shutdown_all(force_shutdown).await {
                    eprintln!("wells: {err}");
                    self.state.cancel_shutdown();
                    notification_task.abort();
                    notification_task = self
                        .notifications
                        .spawn(self.state.sessions_arc(), self.shutdown_rx.clone());
                    parent_notify_task.abort();
                    parent_notify_task = ParentNotificationDispatcher::spawn(
                        self.state.sessions_arc(),
                        self.shutdown_rx.clone(),
                    );
                    if let Some(task) = collab_task.take() {
                        task.abort();
                    }
                    collab_task = self.state.spawn_collab_listener(self.shutdown_rx.clone());
                    if let Some(task) = stuck_sweep_task.take() {
                        task.abort();
                    }
                    stuck_sweep_task = self.stuck_threshold.map(|threshold| {
                        spawn_stuck_sweep_task(
                            self.state.sessions_arc(),
                            threshold,
                            self.shutdown_rx.clone(),
                        )
                    });
                    continue;
                }
            }

            break;
        }

        log_rotation_task.abort();
        if let Some(task) = codex_id_task {
            task.abort();
        }
        if let Some(mut sweep_task) = stuck_sweep_task
            && tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut sweep_task)
                .await
                .is_err()
        {
            sweep_task.abort();
        }

        // Wait briefly for active client tasks and the notification listener to exit cleanly.
        let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
            while active_tasks.join_next().await.is_some() {}
        })
        .await;
        active_tasks.abort_all();

        if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut notification_task)
            .await
            .is_err()
        {
            notification_task.abort();
        }
        if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut parent_notify_task)
            .await
            .is_err()
        {
            parent_notify_task.abort();
        }

        if let Some(task) = collab_task {
            task.abort();
        }

        // Explicit drop order: close listener before unlinking socket & PID files.
        let DaemonServer {
            listener,
            mut cleanup,
            ..
        } = self;
        drop(listener);
        cleanup.cleanup_now();

        Ok(())
    }

    /// Runs the daemon with `SIGINT` and `SIGTERM` handlers attached (and optionally ignores
    /// `SIGHUP` when running in `--daemonized` background mode).
    pub async fn run_with_signals(self, ignore_sighup: bool) -> Result<(), CoreError> {
        let mut sigint = signal(SignalKind::interrupt())?;
        let mut sigterm = signal(SignalKind::terminate())?;
        let mut sighup = if ignore_sighup {
            Some(signal(SignalKind::hangup())?)
        } else {
            None
        };

        let handle = self.shutdown_handle();
        let signal_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = sigint.recv() => {
                        handle.trigger();
                        break;
                    }
                    _ = sigterm.recv() => {
                        handle.trigger();
                        break;
                    }
                    _ = async {
                        if let Some(ref mut hup) = sighup {
                            let _ = hup.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        // Ignore SIGHUP in daemonized mode so closing a parent terminal
                        // never terminates the background daemon.
                    }
                }
            }
        });

        let result = self.run().await;
        signal_task.abort();
        result
    }
}

fn spawn_stuck_sweep_task(
    sessions: Arc<SessionManager>,
    threshold: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let interval_dur = sweep_interval_for_threshold(threshold);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval_dur);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip the immediate initial tick so newly bound daemons don't do an instant empty scan.
        ticker.tick().await;
        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let _ = sessions.scan_stuck_sessions(threshold);
                }
            }
        }
    })
}

async fn prepare_socket_for_bind(paths: &RuntimePaths) -> Result<(), CoreError> {
    let socket_exists = fs::symlink_metadata(&paths.socket_path).is_ok();
    if !socket_exists {
        // Clean up any orphaned dead PID file when no socket file exists.
        if let Ok(PidStatus::Dead(_) | PidStatus::Corrupt) = inspect_pid_file(&paths.pid_path) {
            let _ = remove_pid_file(&paths.pid_path);
        }
        return Ok(());
    }

    // Step 1: Check whether a live daemon is already responding on this socket.
    if probe_ping(&paths.socket_path, PROBE_TIMEOUT).await {
        let pid = match probe_daemon(&paths.socket_path, PROBE_TIMEOUT).await {
            Ok(Some(status)) => Some(status.pid),
            _ => read_pid_file(&paths.pid_path).ok().flatten(),
        };
        return Err(CoreError::DaemonAlreadyRunning {
            socket_path: paths.socket_path.clone(),
            pid,
        });
    }

    // Step 2: Socket exists but did not respond to ping. Verify recorded PID is not alive.
    let current_pid = std::process::id();
    match inspect_pid_file(&paths.pid_path)? {
        PidStatus::Alive(pid) if pid != current_pid => {
            // Brief retry in case another daemon just bound and is entering its accept loop.
            tokio::time::sleep(Duration::from_millis(100)).await;
            if probe_ping(&paths.socket_path, PROBE_TIMEOUT).await {
                return Err(CoreError::DaemonAlreadyRunning {
                    socket_path: paths.socket_path.clone(),
                    pid: Some(pid),
                });
            }
            return Err(CoreError::StaleSocketUnsafe {
                socket_path: paths.socket_path.clone(),
                pid,
            });
        }
        PidStatus::Alive(_) | PidStatus::Missing | PidStatus::Dead(_) | PidStatus::Corrupt => {
            remove_file_ignore_not_found(&paths.socket_path)?;
            remove_pid_file(&paths.pid_path)?;
        }
    }

    Ok(())
}

async fn handle_connection(
    stream: UnixStream,
    state: Arc<DaemonState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let peer = PeerIdentity::of_socket(stream.as_raw_fd()).ok();
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        let read_res = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = reader.read_line(&mut line) => res,
        };

        let bytes = match read_res {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes == 0 {
            break;
        }

        let dispatch_res = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = state.dispatch_line_internal(&line, peer) => res,
        };
        let (outcome, upgrade) = dispatch_res;

        if let Some(resp) = outcome.response {
            match encode_ndjson_line(&resp) {
                Ok(encoded) => {
                    if write_half.write_all(encoded.as_bytes()).await.is_err() {
                        break;
                    }
                    if write_half.flush().await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        if let Some(upgrade) = upgrade {
            match upgrade {
                ConnectionUpgrade::Events(spec) => {
                    stream_events(spec, &mut reader, &mut write_half, &mut shutdown_rx).await;
                }
                ConnectionUpgrade::Collab(spec) => {
                    stream_collab_events(spec, &mut reader, &mut write_half, &mut shutdown_rx)
                        .await;
                }
                ConnectionUpgrade::Attach(attach) => {
                    stream_attach(
                        *attach,
                        &state,
                        &mut reader,
                        &mut write_half,
                        &mut shutdown_rx,
                    )
                    .await;
                }
            }
            break;
        }

        // Trigger shutdown ONLY AFTER the response has been written and flushed!
        if outcome.trigger_shutdown {
            state.trigger_shutdown();
            break;
        }
    }
}

async fn stream_events(
    mut spec: EventStreamSpec,
    reader: &mut BufReader<OwnedReadHalf>,
    write_half: &mut OwnedWriteHalf,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let mut client_line = String::new();
    let mut pending_lagged: u64 = 0;

    loop {
        client_line.clear();
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            read_res = reader.read_line(&mut client_line) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            recv_res = spec.rx.recv() => {
                match recv_res {
                    Ok(event) => {
                        if !event_matches_filter(&event, spec.target_filter.as_ref()) {
                            continue;
                        }
                        let lagged = (pending_lagged > 0).then_some(pending_lagged);
                        pending_lagged = 0;
                        let payload = EventsNotification { event, lagged };
                        let Ok(notif) = JsonRpcNotification::typed(
                            notification::EVENTS_NOTIFICATION,
                            &payload,
                        ) else {
                            break;
                        };
                        let Ok(encoded) = encode_ndjson_line(&notif) else {
                            break;
                        };
                        if write_half.write_all(encoded.as_bytes()).await.is_err() {
                            break;
                        }
                        if write_half.flush().await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        pending_lagged = pending_lagged.saturating_add(skipped);
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn write_ndjson_frame<T: serde::Serialize>(
    write_half: &mut OwnedWriteHalf,
    frame: &T,
) -> bool {
    let Ok(encoded) = encode_ndjson_line(frame) else {
        return false;
    };
    if write_half.write_all(encoded.as_bytes()).await.is_err() {
        return false;
    }
    write_half.flush().await.is_ok()
}

async fn send_attach_output(
    write_half: &mut OwnedWriteHalf,
    session_id: &SessionId,
    data: Vec<u8>,
) -> bool {
    let payload = SessionOutputNotification {
        session_id: session_id.clone(),
        data,
    };
    let Ok(notif) = JsonRpcNotification::typed(notification::SESSION_OUTPUT, &payload) else {
        return false;
    };
    write_ndjson_frame(write_half, &notif).await
}

async fn drain_attach_output(
    output_rx: &mut broadcast::Receiver<Vec<u8>>,
    session_id: &SessionId,
    write_half: &mut OwnedWriteHalf,
) {
    loop {
        match output_rx.try_recv() {
            Ok(chunk) => {
                if !send_attach_output(write_half, session_id, chunk).await {
                    break;
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
        }
    }
}

async fn stream_attach(
    mut attach: AttachSession,
    state: &DaemonState,
    reader: &mut BufReader<OwnedReadHalf>,
    write_half: &mut OwnedWriteHalf,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let session_id = attach.session_id().clone();

    // Send the initial VT100 formatted screen snapshot immediately after `SessionAttachResult`.
    let Ok(snapshot_notif) =
        JsonRpcNotification::typed(notification::SESSION_SNAPSHOT, &attach.snapshot)
    else {
        return;
    };
    if !write_ndjson_frame(write_half, &snapshot_notif).await {
        return;
    }

    // If the session was already exited at attach time, close cleanly after flushing snapshot.
    if attach.is_exited() {
        return;
    }

    // NOTE: Do NOT clear `client_line` at the top of the loop; `AsyncBufReadExt::read_line` is
    // cancel-safe only when its buffer is preserved across cancelled `tokio::select!` branches.
    let mut client_line = String::new();

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            out_res = attach.output_rx.recv() => {
                match out_res {
                    Ok(chunk) => {
                        if !send_attach_output(write_half, &session_id, chunk).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Recover cleanly from slow-consumer broadcast lag without dropping attach.
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            read_res = reader.read_line(&mut client_line) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = std::mem::take(&mut client_line);
                        match decode_ndjson_line(&line) {
                            Ok(JsonRpcMessage::Notification(notif)) => {
                                if notif.method == notification::SESSION_INPUT {
                                    if let Ok(input) = notif.parse_params::<SessionInputNotification>() {
                                        let _ = state
                                            .sessions()
                                            .write_raw_input(&session_id, &input.data);
                                    }
                                } else if notif.method == method::SESSION_RESIZE
                                    && let Ok(mut resize) = notif.parse_params::<SessionResizeParams>()
                                {
                                    if resize.target.is_empty() {
                                        resize.target = session_id.as_str().to_owned();
                                    }
                                    let _ = state.sessions().resize(resize);
                                }
                            }
                            Ok(JsonRpcMessage::Request(req)) => {
                                let resp = if req.method == method::SESSION_RESIZE {
                                    match req.parse_params::<SessionResizeParams>() {
                                        Ok(mut resize) => {
                                            if resize.target.is_empty() {
                                                resize.target = session_id.as_str().to_owned();
                                            }
                                            match state.sessions().resize(resize) {
                                                Ok(result) => {
                                                    match JsonRpcResponse::typed_ok(req.id.clone(), &result) {
                                                        Ok(ok_resp) => ok_resp,
                                                        Err(err) => JsonRpcResponse::err(
                                                            Some(req.id),
                                                            JsonRpcError::internal_error(err.to_string()),
                                                        ),
                                                    }
                                                }
                                                Err(err) => JsonRpcResponse::err(Some(req.id), err),
                                            }
                                        }
                                        Err(err) => JsonRpcResponse::err(
                                            Some(req.id),
                                            err.to_jsonrpc_error(),
                                        ),
                                    }
                                } else {
                                    JsonRpcResponse::err(
                                        Some(req.id),
                                        JsonRpcError::invalid_state(
                                            "connection is currently in session.attach streaming mode",
                                        ),
                                    )
                                };
                                if !write_ndjson_frame(write_half, &resp).await {
                                    break;
                                }
                            }
                            Ok(JsonRpcMessage::Response(_)) | Err(_) => {}
                        }
                    }
                }
            }
            ev_res = attach.event_rx.recv() => {
                match ev_res {
                    Ok(
                        DaemonEvent::SessionExited {
                            session_id: ev_sid, ..
                        }
                        | DaemonEvent::SessionRemoved {
                            session_id: ev_sid, ..
                        },
                    ) if ev_sid == session_id => {
                        drain_attach_output(&mut attach.output_rx, &session_id, write_half).await;
                        break;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let still_running = matches!(
                            state.sessions().get(session_id.as_str()),
                            Ok(res) if !res.session.process.is_exited()
                        );
                        if !still_running {
                            drain_attach_output(&mut attach.output_rx, &session_id, write_half).await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

fn remove_file_ignore_not_found(path: &PathBuf) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CoreError::Io(err)),
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wells_protocol::{RequestId, error_code};

    use super::*;

    fn test_state() -> (DaemonState, watch::Receiver<bool>) {
        DaemonState::new(PathBuf::from("/tmp/wells-test/daemon.sock"), 4242, "0.1.0")
    }

    #[tokio::test]
    async fn router_dispatches_ping_status_and_shutdown() {
        let (state, shutdown_rx) = test_state();

        // server.ping (no params field)
        let ping_out = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":1,"method":"server.ping"}"#)
            .await;
        assert!(!ping_out.trigger_shutdown);
        let ping_resp = ping_out.response.expect("ping response");
        assert_eq!(ping_resp.id, Some(RequestId::Number(1)));
        let ping_res: ServerPingResult = ping_resp.parse_result().expect("parse ping result");
        assert!(ping_res.pong);
        assert_eq!(ping_res.protocol_version, PROTOCOL_VERSION);
        assert_eq!(ping_res.server_version, "0.1.0");
        assert!(ping_res.timestamp_ms > 0);

        // server.status (empty object params)
        let status_out = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":"req-status","method":"server.status","params":{}}"#,
            )
            .await;
        assert!(!status_out.trigger_shutdown);
        let status_resp = status_out.response.expect("status response");
        assert_eq!(status_resp.id, Some(RequestId::String("req-status".into())));
        let status_res: ServerStatusResult =
            status_resp.parse_result().expect("parse status result");
        assert_eq!(status_res.pid, 4242);
        assert_eq!(status_res.protocol_version, PROTOCOL_VERSION);
        assert_eq!(status_res.server_version, "0.1.0");
        assert_eq!(status_res.binary_version, "0.1.0");
        assert_eq!(status_res.session_count, 0);
        assert_eq!(status_res.running_session_count, 0);
        assert_eq!(status_res.socket_path, "/tmp/wells-test/daemon.sock");

        // session.list on empty daemon
        let list_out = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":2,"method":"session.list"}"#)
            .await;
        let list_res: wells_protocol::SessionListResult = list_out
            .response
            .expect("list response")
            .parse_result()
            .expect("parse list result");
        assert!(list_res.sessions.is_empty());

        // session.get on nonexistent target returns SESSION_NOT_FOUND (-32001)
        let missing_out = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":22,"method":"session.get","params":{"target":"nope"}}"#,
            )
            .await;
        assert_eq!(
            missing_out
                .response
                .expect("missing response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        // session.send and session.resize are wired into the router
        let missing_send = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":23,"method":"session.send","params":{"target":"nope","text":"hi"}}"#,
            )
            .await;
        assert_eq!(
            missing_send
                .response
                .expect("missing send response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        let missing_resize = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":24,"method":"session.resize","params":{"target":"nope","cols":100,"rows":30}}"#,
            )
            .await;
        assert_eq!(
            missing_resize
                .response
                .expect("missing resize response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        let missing_report = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":25,"method":"session.report","params":{"target":"nope","state":"needs_you","app":"claude"}}"#,
            )
            .await;
        assert_eq!(
            missing_report
                .response
                .expect("missing report response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        let invalid_report_state = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":26,"method":"session.report","params":{"target":"nope","state":"bogus"}}"#,
            )
            .await;
        assert_eq!(
            invalid_report_state
                .response
                .expect("invalid report state response")
                .error
                .expect("error")
                .code,
            error_code::INVALID_PARAMS
        );

        // server.shutdown triggers shutdown flag without firing channel prematurely
        let shutdown_out = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"server.shutdown","params":{"force":true}}"#,
            )
            .await;
        assert!(shutdown_out.trigger_shutdown);
        assert!(state.shutdown_force());
        assert!(
            !*shutdown_rx.borrow(),
            "shutdown channel must only fire after caller flushes response"
        );
        let shutdown_resp = shutdown_out.response.expect("shutdown response");
        let shutdown_res: ServerShutdownResult =
            shutdown_resp.parse_result().expect("parse shutdown result");
        assert!(shutdown_res.shutting_down);
    }

    #[tokio::test]
    async fn router_returns_standard_jsonrpc_errors() {
        let (state, _) = test_state();

        // Parse error (-32700)
        let bad_json = state.dispatch_line("{not valid json\n").await;
        assert!(!bad_json.trigger_shutdown);
        let err = bad_json
            .response
            .expect("parse error response")
            .error
            .expect("error payload");
        assert_eq!(err.code, error_code::PARSE_ERROR);

        // Invalid request (-32600)
        let bad_ver = state
            .dispatch_line(r#"{"jsonrpc":"1.0","id":1,"method":"server.ping"}"#)
            .await;
        let err = bad_ver
            .response
            .expect("invalid request response")
            .error
            .expect("error payload");
        assert_eq!(err.code, error_code::INVALID_REQUEST);

        // Method not found (-32601)
        let unknown = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":7,"method":"foo.bar"}"#)
            .await;
        let resp = unknown.response.expect("method not found response");
        assert_eq!(resp.id, Some(RequestId::Number(7)));
        assert_eq!(
            resp.error.expect("error").code,
            error_code::METHOD_NOT_FOUND
        );

        // session.attach with missing params -> INVALID_PARAMS (-32602)
        let bad_attach = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":8,"method":"session.attach"}"#)
            .await;
        let resp = bad_attach.response.expect("bad attach params response");
        assert_eq!(resp.id, Some(RequestId::Number(8)));
        assert_eq!(resp.error.expect("error").code, error_code::INVALID_PARAMS);

        // session.attach on nonexistent target -> SESSION_NOT_FOUND (-32001)
        let missing_attach = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":14,"method":"session.attach","params":{"target":"nope","cols":80,"rows":24}}"#,
            )
            .await;
        assert_eq!(
            missing_attach
                .response
                .expect("missing attach response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        // session.wait on nonexistent target -> SESSION_NOT_FOUND (-32001)
        let missing_wait = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":11,"method":"session.wait","params":{"target":"nope"}}"#,
            )
            .await;
        assert_eq!(
            missing_wait
                .response
                .expect("missing wait response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        // events.subscribe with missing target -> SESSION_NOT_FOUND (-32001)
        let missing_sub = state
            .dispatch_line(
                r#"{"jsonrpc":"2.0","id":12,"method":"events.subscribe","params":{"target":"nope"}}"#,
            )
            .await;
        assert_eq!(
            missing_sub
                .response
                .expect("missing sub response")
                .error
                .expect("error")
                .code,
            error_code::SESSION_NOT_FOUND
        );

        // events.subscribe without target succeeds with subscribed=true
        let ok_sub = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":13,"method":"events.subscribe"}"#)
            .await;
        let ok_sub_res: EventsSubscribeResult = ok_sub
            .response
            .expect("ok sub response")
            .parse_result()
            .expect("parse subscribe result");
        assert!(ok_sub_res.subscribed);

        // Invalid params (-32602)
        let bad_params_req = JsonRpcRequest::new(
            9_u64,
            method::SERVER_SHUTDOWN,
            Some(json!({ "force": "yes" })),
        );
        let bad_params_line = encode_ndjson_line(&bad_params_req).expect("encode");
        let bad_params = state.dispatch_line(&bad_params_line).await;
        assert!(!bad_params.trigger_shutdown);
        let resp = bad_params.response.expect("invalid params response");
        assert_eq!(resp.id, Some(RequestId::Number(9)));
        assert_eq!(resp.error.expect("error").code, error_code::INVALID_PARAMS);

        // Non-object params on server.ping -> Invalid params (-32602)
        let array_params = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":10,"method":"server.ping","params":[1]}"#)
            .await;
        let resp = array_params.response.expect("array params response");
        assert_eq!(resp.error.expect("error").code, error_code::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn router_ignores_notifications_and_rejects_client_responses() {
        let (state, _) = test_state();

        let notif_out = state
            .dispatch_line(r#"{"jsonrpc":"2.0","method":"session.input","params":{"data":[]}}"#)
            .await;
        assert!(notif_out.response.is_none());
        assert!(!notif_out.trigger_shutdown);

        let unexpected_resp = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":5,"result":{"ok":true}}"#)
            .await;
        let resp = unexpected_resp
            .response
            .expect("client response frame must return invalid request error");
        assert_eq!(resp.id, Some(RequestId::Number(5)));
        assert_eq!(resp.error.expect("error").code, error_code::INVALID_REQUEST);
    }

    #[tokio::test]
    async fn handle_connection_streams_filtered_events_and_waits_over_unix_pair() {
        use wells_protocol::{AgentState, ProcessState, WaitCondition};

        use crate::client::DaemonClient;

        let (raw_state, shutdown_rx) = test_state();
        let state = Arc::new(raw_state);

        let sid_a = state.sessions().insert_test_session(
            "aa110001",
            Some("alpha"),
            ProcessState::Running { pid: 5001 },
            AgentState::Working,
        );
        let _sid_b = state.sessions().insert_test_session(
            "bb220002",
            Some("beta"),
            ProcessState::Running { pid: 5002 },
            AgentState::Working,
        );

        // Connection 1: event subscriber filtered to `alpha`.
        let (srv_sub, cli_sub) = UnixStream::pair().expect("unix stream pair");
        let sub_task = tokio::spawn(handle_connection(
            srv_sub,
            Arc::clone(&state),
            shutdown_rx.clone(),
        ));
        let mut sub = DaemonClient::from_stream(cli_sub)
            .events_subscribe(&EventsSubscribeParams {
                target: Some("alpha".to_owned()),
            })
            .await
            .expect("subscribe filtered to alpha");

        // Connection 2: blocking `session.wait` on `alpha` for `blocked`.
        let (srv_wait, cli_wait) = UnixStream::pair().expect("unix stream pair");
        let wait_conn_task = tokio::spawn(handle_connection(
            srv_wait,
            Arc::clone(&state),
            shutdown_rx.clone(),
        ));
        let mut wait_client = DaemonClient::from_stream(cli_wait);
        let wait_call = tokio::spawn(async move {
            let res = wait_client
                .session_wait(&SessionWaitParams {
                    target: "alpha".to_owned(),
                    states: vec![WaitCondition::Blocked],
                    timeout_ms: Some(2_000),
                })
                .await;
            (wait_client, res)
        });

        tokio::task::yield_now().await;

        // Report on `beta` (should NOT match alpha's filtered stream or alpha's wait).
        state
            .sessions()
            .report(SessionReportParams {
                target: "beta".to_owned(),
                state: AgentState::Blocked,
                app: Some("other".to_owned()),
                message: None,
                ..Default::default()
            })
            .expect("report beta");

        // Report on `alpha` (should arrive on filtered stream and unblock wait).
        state
            .sessions()
            .report(SessionReportParams {
                target: "alpha".to_owned(),
                state: AgentState::Blocked,
                app: Some("claude".to_owned()),
                message: Some("approve?".to_owned()),
                ..Default::default()
            })
            .expect("report alpha");

        let notif = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .expect("sub event timeout")
            .expect("sub event ok")
            .expect("sub event some");
        assert!(notif.lagged.is_none());
        assert!(matches!(
            notif.event,
            DaemonEvent::SessionStatusChanged {
                ref session_id,
                ref current,
                ..
            } if session_id == &sid_a
                && current.state == AgentState::Blocked
                && current.app.as_deref() == Some("claude")
        ));

        let (mut wait_client, wait_res) = wait_call.await.expect("wait_call join");
        let wait_ok = wait_res.expect("session_wait must unblock");
        assert_eq!(wait_ok.session.id, sid_a);
        assert_eq!(wait_ok.matched, WaitCondition::Blocked);

        // Calling session_wait for `done` with short timeout returns structured -32005 timeout.
        let timeout_err = wait_client
            .session_wait(&SessionWaitParams {
                target: "alpha".to_owned(),
                states: vec![WaitCondition::Done],
                timeout_ms: Some(40),
            })
            .await
            .expect_err("wait for done should time out");
        assert!(matches!(
            timeout_err,
            CoreError::RpcError(ref e) if e.code == error_code::TIMEOUT
        ));

        // Triggering daemon shutdown terminates the event stream with clean EOF (`Ok(None)`).
        state.trigger_shutdown();
        let eof = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .expect("eof timeout")
            .expect("eof ok");
        assert!(eof.is_none(), "expected clean EOF on daemon shutdown");

        drop(wait_client);
        drop(sub);
        sub_task.await.expect("sub_task join");
        wait_conn_task.await.expect("wait_conn_task join");
    }

    #[tokio::test]
    async fn handle_connection_streams_attach_snapshot_broadcast_and_clean_exit() {
        use wells_protocol::{AgentState, ProcessState};

        use crate::client::{AttachEvent, DaemonClient};

        let (raw_state, shutdown_rx) = test_state();
        let state = Arc::new(raw_state);

        let sid = state.sessions().insert_test_session(
            "cc330001",
            Some("shared"),
            ProcessState::Running { pid: 6001 },
            AgentState::Working,
        );
        state
            .sessions()
            .push_test_output("shared", b"\x1b[32mREADY_IN_SNAPSHOT\x1b[0m\r\n");

        // Attach client #1 over UnixStream::pair().
        let (srv1, cli1) = UnixStream::pair().expect("unix pair 1");
        let task1 = tokio::spawn(handle_connection(
            srv1,
            Arc::clone(&state),
            shutdown_rx.clone(),
        ));
        let mut attach1 = DaemonClient::from_stream(cli1)
            .session_attach(&SessionAttachParams {
                target: "shared".to_owned(),
                cols: 80,
                rows: 24,
            })
            .await
            .expect("attach client 1");
        assert_eq!(attach1.info().session.id, sid);

        // First frame must be Snapshot containing prior screen text.
        match tokio::time::timeout(Duration::from_secs(2), attach1.next_event())
            .await
            .expect("snapshot 1 timeout")
            .expect("snapshot 1 ok")
        {
            AttachEvent::Snapshot(snap) => {
                assert_eq!(snap.session_id, sid);
                assert!(
                    String::from_utf8_lossy(&snap.data).contains("READY_IN_SNAPSHOT"),
                    "snapshot 1 must contain prior output"
                );
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }

        // Attach client #2 concurrently over UnixStream::pair().
        let (srv2, cli2) = UnixStream::pair().expect("unix pair 2");
        let task2 = tokio::spawn(handle_connection(
            srv2,
            Arc::clone(&state),
            shutdown_rx.clone(),
        ));
        let mut attach2 = DaemonClient::from_stream(cli2)
            .session_attach(&SessionAttachParams {
                target: "shared".to_owned(),
                cols: 80,
                rows: 24,
            })
            .await
            .expect("attach client 2");

        match tokio::time::timeout(Duration::from_secs(2), attach2.next_event())
            .await
            .expect("snapshot 2 timeout")
            .expect("snapshot 2 ok")
        {
            AttachEvent::Snapshot(snap) => {
                assert!(String::from_utf8_lossy(&snap.data).contains("READY_IN_SNAPSHOT"));
            }
            other => panic!("expected Snapshot 2, got {other:?}"),
        }

        assert_eq!(
            state
                .sessions()
                .attached_client_count("shared")
                .expect("client count"),
            2
        );

        // Broadcast live output chunk: BOTH clients must receive it.
        state
            .sessions()
            .push_test_output("shared", b"BROADCAST_LIVE\r\n");

        let ev1 = tokio::time::timeout(Duration::from_secs(2), attach1.next_event())
            .await
            .expect("output 1 timeout")
            .expect("output 1 ok");
        let ev2 = tokio::time::timeout(Duration::from_secs(2), attach2.next_event())
            .await
            .expect("output 2 timeout")
            .expect("output 2 ok");
        assert_eq!(ev1, AttachEvent::Output(b"BROADCAST_LIVE\r\n".to_vec()));
        assert_eq!(ev2, AttachEvent::Output(b"BROADCAST_LIVE\r\n".to_vec()));

        // Client #1 detaches cleanly -> server task exits and decrements attached_clients to 1.
        drop(attach1);
        task1.await.expect("task1 join");
        assert_eq!(
            state
                .sessions()
                .attached_client_count("shared")
                .expect("client count after detach"),
            1
        );

        // Push trailing output and immediately mark session exited -> client #2 drains output then gets Closed.
        state.sessions().push_test_output("shared", b"BYE_TAIL\r\n");
        state.sessions().mark_test_session_exited("shared", 0);

        let mut saw_tail = false;
        let mut saw_closed = false;
        for _ in 0..4 {
            match tokio::time::timeout(Duration::from_secs(2), attach2.next_event())
                .await
                .expect("exit drain timeout")
                .expect("exit drain ok")
            {
                AttachEvent::Output(bytes) if bytes == b"BYE_TAIL\r\n" => saw_tail = true,
                AttachEvent::Closed => {
                    saw_closed = true;
                    break;
                }
                other => panic!("unexpected attach2 event: {other:?}"),
            }
        }
        assert!(
            saw_tail,
            "client #2 must receive trailing output before EOF"
        );
        assert!(saw_closed, "client #2 must receive clean Closed on exit");

        drop(attach2);
        task2.await.expect("task2 join");
        assert_eq!(
            state
                .sessions()
                .attached_client_count("shared")
                .expect("client count after exit"),
            0
        );

        // Attaching to an already-exited session returns Snapshot followed immediately by Closed.
        let (srv3, cli3) = UnixStream::pair().expect("unix pair 3");
        let task3 = tokio::spawn(handle_connection(
            srv3,
            Arc::clone(&state),
            shutdown_rx.clone(),
        ));
        let mut attach3 = DaemonClient::from_stream(cli3)
            .session_attach(&SessionAttachParams {
                target: "shared".to_owned(),
                cols: 80,
                rows: 24,
            })
            .await
            .expect("attach to exited session");
        assert!(attach3.info().session.process.is_exited());
        match tokio::time::timeout(Duration::from_secs(2), attach3.next_event())
            .await
            .expect("exited snapshot timeout")
            .expect("exited snapshot ok")
        {
            AttachEvent::Snapshot(snap) => {
                assert!(String::from_utf8_lossy(&snap.data).contains("BYE_TAIL"));
            }
            other => panic!("expected Snapshot on exited session, got {other:?}"),
        }
        let closed3 = tokio::time::timeout(Duration::from_secs(2), attach3.next_event())
            .await
            .expect("exited close timeout")
            .expect("exited close ok");
        assert_eq!(closed3, AttachEvent::Closed);

        drop(attach3);
        task3.await.expect("task3 join");
    }
}

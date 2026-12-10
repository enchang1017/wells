//! Concurrent macOS Unix Domain Socket JSON-RPC 2.0 daemon server and request router.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::task::JoinSet;
use wells_protocol::{
    JsonRpcError, JsonRpcMessage, JsonRpcRequest, JsonRpcResponse, PROTOCOL_VERSION,
    ServerPingParams, ServerPingResult, ServerShutdownParams, ServerShutdownResult,
    ServerStatusParams, ServerStatusResult, SessionGetParams, SessionKillParams, SessionListParams,
    SessionReadParams, SessionRemoveParams, SessionReportParams, SessionResizeParams,
    SessionSendParams, SessionSpawnParams, decode_ndjson_line, encode_ndjson_line, method,
};

use crate::client::{probe_daemon, probe_ping};
use crate::error::CoreError;
use crate::paths::{RuntimePaths, validate_socket_path};
use crate::pid::{
    PidStatus, inspect_pid_file, read_pid_file, remove_pid_file, remove_pid_file_if_matches,
    write_pid_file,
};
use crate::session::SessionManager;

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

/// Shared runtime state backing the JSON-RPC 2.0 dispatcher.
pub struct DaemonState {
    started_at: Instant,
    pid: u32,
    socket_path: PathBuf,
    server_version: String,
    sessions: SessionManager,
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
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let sessions = SessionManager::new(socket_path.clone());
        let state = Self {
            started_at: Instant::now(),
            pid,
            socket_path,
            server_version: server_version.into(),
            sessions,
            shutdown_tx,
            shutdown_force: AtomicBool::new(false),
        };
        (state, shutdown_rx)
    }

    /// Returns the managed PTY [`SessionManager`].
    pub fn sessions(&self) -> &SessionManager {
        &self.sessions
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

    /// Parses and dispatches a single NDJSON frame according to JSON-RPC 2.0 rules.
    pub async fn dispatch_line(&self, line: &str) -> DispatchOutcome {
        let message = match decode_ndjson_line(line) {
            Ok(msg) => msg,
            Err(err) => {
                return DispatchOutcome {
                    response: Some(JsonRpcResponse::err(None, err.to_jsonrpc_error())),
                    trigger_shutdown: false,
                };
            }
        };

        match message {
            JsonRpcMessage::Request(req) => self.dispatch_request(req).await,
            JsonRpcMessage::Notification(_) => DispatchOutcome {
                response: None,
                trigger_shutdown: false,
            },
            JsonRpcMessage::Response(resp) => DispatchOutcome {
                response: Some(JsonRpcResponse::err(
                    resp.id,
                    JsonRpcError::invalid_request("unexpected JSON-RPC response frame from client"),
                )),
                trigger_shutdown: false,
            },
        }
    }

    /// Dispatches a validated JSON-RPC 2.0 request.
    pub async fn dispatch_request(&self, req: JsonRpcRequest) -> DispatchOutcome {
        match req.method.as_str() {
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
                Ok(params) => match self.sessions.spawn(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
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
                Ok(params) => match self.sessions.send(params) {
                    Ok(result) => typed_ok_outcome(req.id, &result, false),
                    Err(err) => error_outcome(req.id, err),
                },
                Err(err) => error_outcome(req.id, err.to_jsonrpc_error()),
            },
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
            unknown => error_outcome(req.id, JsonRpcError::method_not_found(unknown)),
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

/// Bound Unix Domain Socket daemon server accepting concurrent JSON-RPC 2.0 clients.
pub struct DaemonServer {
    // `listener` is declared before `cleanup` so it is always dropped before files are unlinked.
    listener: UnixListener,
    paths: RuntimePaths,
    state: Arc<DaemonState>,
    shutdown_rx: watch::Receiver<bool>,
    cleanup: SocketCleanupGuard,
}

impl DaemonServer {
    /// Safely prepares directories, recovers stale sockets if dead, binds the Unix socket,
    /// and writes the daemon PID file.
    pub async fn bind(paths: RuntimePaths) -> Result<Self, CoreError> {
        validate_socket_path(&paths.socket_path)?;
        paths.ensure_dirs()?;

        prepare_socket_for_bind(&paths).await?;

        let listener = UnixListener::bind(&paths.socket_path)?;
        let _ = fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600));

        let pid = std::process::id();
        let cleanup =
            SocketCleanupGuard::new(paths.socket_path.clone(), paths.pid_path.clone(), pid);
        write_pid_file(&paths.pid_path, pid)?;

        let (state, shutdown_rx) =
            DaemonState::new(paths.socket_path.clone(), pid, env!("CARGO_PKG_VERSION"));

        Ok(Self {
            listener,
            paths,
            state: Arc::new(state),
            shutdown_rx,
            cleanup,
        })
    }

    /// Returns the resolved runtime paths for this server.
    pub fn paths(&self) -> &RuntimePaths {
        &self.paths
    }

    /// Returns a handle to trigger graceful shutdown programmatically.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.state.shutdown_handle()
    }

    /// Runs the accept loop until graceful shutdown is triggered via `server.shutdown`
    /// or [`ShutdownHandle::trigger`].
    pub async fn run(mut self) -> Result<(), CoreError> {
        let mut active_tasks: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                biased;
                changed = self.shutdown_rx.changed() => {
                    if changed.is_err() || *self.shutdown_rx.borrow() {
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

        // Wait briefly for active client tasks to finish flushing responses and exit cleanly.
        let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
            while active_tasks.join_next().await.is_some() {}
        })
        .await;
        active_tasks.abort_all();

        // Terminate all active managed session process groups cleanly so zero orphans survive.
        let force_shutdown = self.state.shutdown_force();
        self.state.sessions().shutdown_all(force_shutdown).await;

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

        let outcome = state.dispatch_line(&line).await;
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

        // Trigger shutdown ONLY AFTER the response has been written and flushed!
        if outcome.trigger_shutdown {
            state.trigger_shutdown();
            break;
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

        // Unimplemented future RPC method also returns MethodNotFound (-32601)
        let unimpl = state
            .dispatch_line(r#"{"jsonrpc":"2.0","id":8,"method":"events.subscribe"}"#)
            .await;
        let resp = unimpl.response.expect("unimplemented method response");
        assert_eq!(resp.id, Some(RequestId::Number(8)));
        assert_eq!(
            resp.error.expect("error").code,
            error_code::METHOD_NOT_FOUND
        );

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
}

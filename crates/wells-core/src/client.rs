//! Async Unix Domain Socket JSON-RPC 2.0 client and macOS detached daemon lifecycle helpers.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use wells_protocol::{
    EventsNotification, EventsSubscribeParams, EventsSubscribeResult, JsonRpcMessage,
    JsonRpcNotification, JsonRpcRequest, RequestId, ServerPingParams, ServerPingResult,
    ServerShutdownParams, ServerShutdownResult, ServerStatusParams, ServerStatusResult,
    SessionAdoptParams, SessionAdoptResult, SessionAttachParams, SessionAttachResult,
    SessionDeliverCancelParams, SessionDeliverCancelResult, SessionDeliverParams,
    SessionDeliverResult, SessionGetParams, SessionGetResult, SessionId, SessionInputNotification,
    SessionKillParams, SessionKillResult, SessionLabelParams, SessionLabelResult,
    SessionListParams, SessionListResult, SessionOutputNotification, SessionParentNotifyParams,
    SessionParentNotifyResult, SessionPreserveParams, SessionPreserveResult,
    SessionQuickReplyParams, SessionQuickReplyResult, SessionReadParams, SessionReadResult,
    SessionRecoverParams, SessionRecoverResult, SessionRemoveParams, SessionRemoveResult,
    SessionReportParams, SessionReportResult, SessionResizeParams, SessionResizeResult,
    SessionSendParams, SessionSendResult, SessionSnapshotNotification, SessionSpawnParams,
    SessionSpawnResult, SessionSuperviseCancelParams, SessionSuperviseCancelResult,
    SessionSuperviseParams, SessionSuperviseResult, SessionUpdateMetaParams,
    SessionUpdateMetaResult, SessionWaitParams, SessionWaitResult, decode_ndjson_line,
    encode_ndjson_line, method, notification,
};

use crate::error::CoreError;
use crate::paths::{
    ENV_WELLS_LOG_DIR, ENV_WELLS_SOCKET, ENV_WELLS_STATE_DIR, RuntimePaths, validate_socket_path,
};
use crate::pid::{PidStatus, inspect_pid_file, is_process_alive, remove_pid_file};

/// Default timeout for individual JSON-RPC requests over the local Unix socket.
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout while waiting for a freshly spawned detached daemon to answer `server.ping`.
pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout while waiting for a stopping daemon to unlink its socket and exit.
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of a `stop_daemon` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StopOutcome {
    /// `true` if a running daemon was stopped during this call.
    pub stopped: bool,
    /// `true` if a daemon was running when stop was requested.
    pub was_running: bool,
    /// PID of the daemon that was stopped, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Target socket path.
    pub socket_path: String,
}

/// Async NDJSON JSON-RPC 2.0 client connected to `wells-core` over a Unix Domain Socket.
pub struct DaemonClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
    timeout: Duration,
}

impl DaemonClient {
    /// Connects to an active `wells-core` Unix Domain Socket.
    pub async fn connect(socket_path: &Path) -> Result<Self, CoreError> {
        validate_socket_path(socket_path)?;
        let stream = UnixStream::connect(socket_path).await.map_err(|err| {
            if is_socket_unreachable_error(&err) {
                CoreError::DaemonNotRunning {
                    socket_path: socket_path.to_path_buf(),
                }
            } else {
                CoreError::Io(err)
            }
        })?;

        Ok(Self::from_stream(stream))
    }

    pub(crate) fn from_stream(stream: UnixStream) -> Self {
        let (read_half, write_half) = stream.into_split();
        Self {
            reader: BufReader::new(read_half),
            writer: write_half,
            next_id: 0,
            timeout: DEFAULT_RPC_TIMEOUT,
        }
    }

    /// Configures the per-request response timeout for this client.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sends a typed JSON-RPC 2.0 request and awaits the matching typed response.
    pub async fn call<P, R>(&mut self, rpc_method: &str, params: &P) -> Result<R, CoreError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        self.call_with_timeout(rpc_method, params, Some(self.timeout))
            .await
    }

    async fn call_with_timeout<P, R>(
        &mut self,
        rpc_method: &str,
        params: &P,
        timeout: Option<Duration>,
    ) -> Result<R, CoreError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        self.next_id += 1;
        let id = self.next_id;

        let req = JsonRpcRequest::typed(id, rpc_method, params)?;
        let frame = encode_ndjson_line(&req)?;
        self.writer.write_all(frame.as_bytes()).await?;
        self.writer.flush().await?;

        let mut line = String::new();
        let bytes_read = match timeout {
            Some(limit) => tokio::time::timeout(limit, self.reader.read_line(&mut line))
                .await
                .map_err(|_| CoreError::RpcTimeout {
                    method: rpc_method.to_owned(),
                    timeout_ms: limit.as_millis() as u64,
                })??,
            None => self.reader.read_line(&mut line).await?,
        };

        if bytes_read == 0 {
            return Err(CoreError::ConnectionClosed {
                method: rpc_method.to_owned(),
            });
        }

        match decode_ndjson_line(&line)? {
            JsonRpcMessage::Response(resp) => {
                let expected = RequestId::Number(id);
                if resp.id.as_ref() != Some(&expected) {
                    return Err(CoreError::ResponseIdMismatch {
                        method: rpc_method.to_owned(),
                        expected: id,
                        actual: resp
                            .id
                            .map(|found| found.to_string())
                            .unwrap_or_else(|| "null".to_owned()),
                    });
                }
                if let Some(err) = resp.error {
                    return Err(CoreError::RpcError(err));
                }
                Ok(resp.parse_result()?)
            }
            JsonRpcMessage::Request(_) | JsonRpcMessage::Notification(_) => Err(
                CoreError::Protocol(wells_protocol::ProtocolError::InvalidRequest(
                    "expected JSON-RPC response frame from daemon".to_owned(),
                )),
            ),
        }
    }

    /// Invokes `server.ping`.
    pub async fn ping(&mut self) -> Result<ServerPingResult, CoreError> {
        self.call(method::SERVER_PING, &ServerPingParams {}).await
    }

    /// Invokes `server.status`.
    pub async fn status(&mut self) -> Result<ServerStatusResult, CoreError> {
        self.call(method::SERVER_STATUS, &ServerStatusParams {})
            .await
    }

    /// Invokes `server.shutdown`.
    pub async fn shutdown(&mut self, force: bool) -> Result<ServerShutdownResult, CoreError> {
        self.call(method::SERVER_SHUTDOWN, &ServerShutdownParams { force })
            .await
    }

    /// Invokes `session.spawn`.
    pub async fn session_spawn(
        &mut self,
        params: &SessionSpawnParams,
    ) -> Result<SessionSpawnResult, CoreError> {
        self.call(method::SESSION_SPAWN, params).await
    }

    /// Invokes `session.list`.
    pub async fn session_list(
        &mut self,
        params: &SessionListParams,
    ) -> Result<SessionListResult, CoreError> {
        self.call(method::SESSION_LIST, params).await
    }

    /// Invokes `session.get`.
    pub async fn session_get(
        &mut self,
        target: impl Into<String>,
    ) -> Result<SessionGetResult, CoreError> {
        self.call(
            method::SESSION_GET,
            &SessionGetParams {
                target: target.into(),
            },
        )
        .await
    }

    /// Invokes `session.read`.
    pub async fn session_read(
        &mut self,
        params: &SessionReadParams,
    ) -> Result<SessionReadResult, CoreError> {
        self.call(method::SESSION_READ, params).await
    }

    /// Invokes `session.send`.
    pub async fn session_send(
        &mut self,
        params: &SessionSendParams,
    ) -> Result<SessionSendResult, CoreError> {
        self.call(method::SESSION_SEND, params).await
    }

    /// Invokes `session.deliver`; an explicit `timeout_ms` bounds the socket read, otherwise the
    /// daemon's configured draft hold bounds the wait.
    pub async fn session_deliver(
        &mut self,
        params: &SessionDeliverParams,
    ) -> Result<SessionDeliverResult, CoreError> {
        let rpc_timeout = params
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(5_000)));
        self.call_with_timeout(method::SESSION_DELIVER, params, rpc_timeout)
            .await
    }

    /// Invokes `session.deliver_cancel`.
    pub async fn session_deliver_cancel(
        &mut self,
        params: &SessionDeliverCancelParams,
    ) -> Result<SessionDeliverCancelResult, CoreError> {
        self.call(method::SESSION_DELIVER_CANCEL, params).await
    }

    /// Invokes `session.resize`.
    pub async fn session_resize(
        &mut self,
        params: &SessionResizeParams,
    ) -> Result<SessionResizeResult, CoreError> {
        self.call(method::SESSION_RESIZE, params).await
    }

    /// Invokes `session.report`.
    pub async fn session_report(
        &mut self,
        params: &SessionReportParams,
    ) -> Result<SessionReportResult, CoreError> {
        self.call(method::SESSION_REPORT, params).await
    }

    /// Invokes `session.quick_reply`.
    pub async fn quick_reply(
        &mut self,
        params: SessionQuickReplyParams,
    ) -> Result<SessionQuickReplyResult, CoreError> {
        self.call(method::SESSION_QUICK_REPLY, &params).await
    }

    /// Invokes `session.update_meta`.
    pub async fn session_update_meta(
        &mut self,
        params: &SessionUpdateMetaParams,
    ) -> Result<SessionUpdateMetaResult, CoreError> {
        self.call(method::SESSION_UPDATE_META, params).await
    }

    /// Invokes `session.label`.
    pub async fn session_label(
        &mut self,
        params: &SessionLabelParams,
    ) -> Result<SessionLabelResult, CoreError> {
        self.call(method::SESSION_LABEL, params).await
    }

    /// Invokes `session.adopt` to register an already-running session as a team member.
    pub async fn session_adopt(
        &mut self,
        params: &SessionAdoptParams,
    ) -> Result<SessionAdoptResult, CoreError> {
        self.call(method::SESSION_ADOPT, params).await
    }

    /// Invokes `session.wait` without an artificial 5s client timeout.
    ///
    /// When `params.timeout_ms` is `Some(ms)`, the socket read timeout is extended by 5000ms of
    /// headroom so the daemon's structured `-32005` timeout error arrives cleanly. When `None`,
    /// the client waits indefinitely until a condition matches or the connection closes.
    pub async fn session_wait(
        &mut self,
        params: &SessionWaitParams,
    ) -> Result<SessionWaitResult, CoreError> {
        let wait_timeout = params
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(5_000)));
        self.call_with_timeout(method::SESSION_WAIT, params, wait_timeout)
            .await
    }

    /// Invokes `session.supervise` with headroom matching `params.timeout_ms` and any interrupt
    /// grace period so structured timeout/interrupt results always arrive cleanly.
    pub async fn session_supervise(
        &mut self,
        params: &SessionSuperviseParams,
    ) -> Result<SessionSuperviseResult, CoreError> {
        let headroom_ms = params
            .interrupt_grace_ms
            .unwrap_or(crate::session::DEFAULT_KILL_GRACE_MS)
            .saturating_add(8_000);
        let rpc_timeout = params
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(headroom_ms)));
        self.call_with_timeout(method::SESSION_SUPERVISE, params, rpc_timeout)
            .await
    }

    /// Invokes `session.supervise_cancel` with headroom for optional child `killpg` termination.
    pub async fn session_supervise_cancel(
        &mut self,
        params: &SessionSuperviseCancelParams,
    ) -> Result<SessionSuperviseCancelResult, CoreError> {
        let grace_ms = if params.interrupt_children {
            params
                .grace_ms
                .unwrap_or(crate::session::DEFAULT_KILL_GRACE_MS)
                .saturating_add(5_000)
        } else {
            5_000
        };
        self.call_with_timeout(
            method::SESSION_SUPERVISE_CANCEL,
            params,
            Some(Duration::from_millis(grace_ms)),
        )
        .await
    }

    /// Invokes `session.parent_notify`.
    pub async fn session_parent_notify(
        &mut self,
        params: &SessionParentNotifyParams,
    ) -> Result<SessionParentNotifyResult, CoreError> {
        self.call(method::SESSION_PARENT_NOTIFY, params).await
    }

    /// Invokes `session.preserve`.
    pub async fn session_preserve(
        &mut self,
        params: &SessionPreserveParams,
    ) -> Result<SessionPreserveResult, CoreError> {
        self.call(method::SESSION_PRESERVE, params).await
    }

    /// Invokes `session.recover`.
    pub async fn session_recover(
        &mut self,
        params: &SessionRecoverParams,
    ) -> Result<SessionRecoverResult, CoreError> {
        self.call(method::SESSION_RECOVER, params).await
    }

    /// Invokes `session.kill`.
    pub async fn session_kill(
        &mut self,
        params: &SessionKillParams,
    ) -> Result<SessionKillResult, CoreError> {
        self.call(method::SESSION_KILL, params).await
    }

    /// Invokes `session.remove`.
    pub async fn session_remove(
        &mut self,
        params: &SessionRemoveParams,
    ) -> Result<SessionRemoveResult, CoreError> {
        self.call(method::SESSION_REMOVE, params).await
    }

    /// Upgrades this connection into a full-duplex interactive attach stream via `session.attach`.
    pub async fn session_attach(
        mut self,
        params: &SessionAttachParams,
    ) -> Result<AttachClient, CoreError> {
        let info: SessionAttachResult = self.call(method::SESSION_ATTACH, params).await?;
        let session_id = info.session.id.clone();
        Ok(AttachClient {
            info,
            reader: AttachReader {
                reader: self.reader,
                line_buf: String::new(),
            },
            writer: AttachWriter {
                session_id,
                writer: self.writer,
            },
        })
    }

    /// Upgrades this connection into a live real-time daemon event stream via `events.subscribe`.
    pub async fn events_subscribe(
        mut self,
        params: &EventsSubscribeParams,
    ) -> Result<EventSubscription, CoreError> {
        let result: EventsSubscribeResult = self.call(method::EVENTS_SUBSCRIBE, params).await?;
        if !result.subscribed {
            return Err(CoreError::Protocol(
                wells_protocol::ProtocolError::InvalidRequest(
                    "daemon declined events.subscribe".to_owned(),
                ),
            ));
        }
        Ok(EventSubscription {
            reader: self.reader,
            _writer: self.writer,
        })
    }
}

/// Incoming frame received on an attached session stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachEvent {
    /// Initial VT100 formatted screen snapshot and cursor state.
    Snapshot(SessionSnapshotNotification),
    /// Live raw PTY output chunk.
    Output(Vec<u8>),
    /// The daemon closed the attach stream cleanly (e.g., session exited or daemon stopped).
    Closed,
}

/// Full-duplex interactive attach handle returned by [`DaemonClient::session_attach`].
///
/// Can be used directly or split via [`AttachClient::split`] into independent read and write
/// halves for deadlock-free concurrent stdin/SIGWINCH forwarding and stdout rendering.
pub struct AttachClient {
    info: SessionAttachResult,
    reader: AttachReader,
    writer: AttachWriter,
}

impl AttachClient {
    /// Returns the negotiated [`SessionAttachResult`] metadata.
    pub fn info(&self) -> &SessionAttachResult {
        &self.info
    }

    /// Splits this attach client into `(info, reader, writer)` for concurrent bidirectional I/O.
    pub fn split(self) -> (SessionAttachResult, AttachReader, AttachWriter) {
        (self.info, self.reader, self.writer)
    }

    /// Reads the next snapshot/output notification from the daemon, or [`AttachEvent::Closed`] on EOF.
    pub async fn next_event(&mut self) -> Result<AttachEvent, CoreError> {
        self.reader.next_event().await
    }

    /// Forwards raw stdin bytes to the attached session via a `session.input` notification.
    pub async fn send_input(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.writer.send_input(bytes).await
    }

    /// Sends a non-blocking `session.resize` notification with updated terminal dimensions.
    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<(), CoreError> {
        self.writer.resize(cols, rows).await
    }
}

/// Read half of an interactive [`AttachClient`] stream.
pub struct AttachReader {
    reader: BufReader<OwnedReadHalf>,
    // Preserved across calls so `next_event()` is cancel-safe inside `tokio::select!`.
    line_buf: String,
}

impl AttachReader {
    /// Awaits the next `session.snapshot` or `session.output` notification, or [`AttachEvent::Closed`].
    pub async fn next_event(&mut self) -> Result<AttachEvent, CoreError> {
        loop {
            let bytes_read = self.reader.read_line(&mut self.line_buf).await?;
            if bytes_read == 0 {
                self.line_buf.clear();
                return Ok(AttachEvent::Closed);
            }

            let line = std::mem::take(&mut self.line_buf);
            match decode_ndjson_line(&line)? {
                JsonRpcMessage::Notification(notif)
                    if notif.method == notification::SESSION_SNAPSHOT =>
                {
                    let payload: SessionSnapshotNotification = notif.parse_params()?;
                    return Ok(AttachEvent::Snapshot(payload));
                }
                JsonRpcMessage::Notification(notif)
                    if notif.method == notification::SESSION_OUTPUT =>
                {
                    let payload: SessionOutputNotification = notif.parse_params()?;
                    return Ok(AttachEvent::Output(payload.data));
                }
                JsonRpcMessage::Response(_) => {
                    // Ignore optional ack responses (e.g., if a peer sent `session.resize` as a request).
                    continue;
                }
                JsonRpcMessage::Notification(notif) => {
                    return Err(CoreError::Protocol(
                        wells_protocol::ProtocolError::InvalidRequest(format!(
                            "unexpected notification method {:?} on attach stream",
                            notif.method
                        )),
                    ));
                }
                JsonRpcMessage::Request(_) => {
                    return Err(CoreError::Protocol(
                        wells_protocol::ProtocolError::InvalidRequest(
                            "unexpected JSON-RPC request frame on attach stream".to_owned(),
                        ),
                    ));
                }
            }
        }
    }
}

/// Write half of an interactive [`AttachClient`] stream.
pub struct AttachWriter {
    session_id: SessionId,
    writer: OwnedWriteHalf,
}

impl AttachWriter {
    /// Forwards raw stdin bytes to the attached session via a `session.input` notification.
    pub async fn send_input(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let notif = JsonRpcNotification::typed(
            notification::SESSION_INPUT,
            &SessionInputNotification {
                session_id: self.session_id.clone(),
                data: bytes.to_vec(),
            },
        )?;
        let frame = encode_ndjson_line(&notif)?;
        self.writer.write_all(frame.as_bytes()).await?;
        self.writer.flush().await?;
        Ok(())
    }

    /// Sends a non-blocking `session.resize` notification with updated terminal dimensions.
    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<(), CoreError> {
        let notif = JsonRpcNotification::typed(
            method::SESSION_RESIZE,
            &SessionResizeParams {
                target: self.session_id.as_str().to_owned(),
                cols,
                rows,
            },
        )?;
        let frame = encode_ndjson_line(&notif)?;
        self.writer.write_all(frame.as_bytes()).await?;
        self.writer.flush().await?;
        Ok(())
    }

    /// Cleanly shuts down the write half of the Unix socket to signal detach EOF.
    pub async fn shutdown(&mut self) -> Result<(), CoreError> {
        self.writer.shutdown().await?;
        Ok(())
    }
}

/// Live streaming handle returned by [`DaemonClient::events_subscribe`].
pub struct EventSubscription {
    reader: BufReader<OwnedReadHalf>,
    // Keep the write half alive so the daemon observes EOF only when this handle is dropped.
    _writer: OwnedWriteHalf,
}

impl EventSubscription {
    /// Awaits the next `events.notification` frame from the daemon, or `Ok(None)` on clean EOF.
    pub async fn next_event(&mut self) -> Result<Option<EventsNotification>, CoreError> {
        let mut line = String::new();
        let bytes_read = self.reader.read_line(&mut line).await?;
        if bytes_read == 0 {
            return Ok(None);
        }

        match decode_ndjson_line(&line)? {
            JsonRpcMessage::Notification(notif)
                if notif.method == notification::EVENTS_NOTIFICATION =>
            {
                let payload: EventsNotification = notif.parse_params()?;
                Ok(Some(payload))
            }
            JsonRpcMessage::Notification(notif) => Err(CoreError::Protocol(
                wells_protocol::ProtocolError::InvalidRequest(format!(
                    "unexpected notification method {:?} on event stream",
                    notif.method
                )),
            )),
            JsonRpcMessage::Request(_) | JsonRpcMessage::Response(_) => Err(CoreError::Protocol(
                wells_protocol::ProtocolError::InvalidRequest(
                    "expected JSON-RPC notification frame on event stream".to_owned(),
                ),
            )),
        }
    }
}

/// Probes whether a live daemon is serving `socket_path` and returns its status if reachable.
pub async fn probe_daemon(
    socket_path: &Path,
    timeout: Duration,
) -> Result<Option<ServerStatusResult>, CoreError> {
    let mut client = match DaemonClient::connect(socket_path).await {
        Ok(client) => client.with_timeout(timeout),
        Err(CoreError::DaemonNotRunning { .. }) => return Ok(None),
        Err(err) => return Err(err),
    };

    match client.status().await {
        Ok(status) => Ok(Some(status)),
        Err(CoreError::ConnectionClosed { .. } | CoreError::Io(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Probes whether a live daemon answers `server.ping` on `socket_path`.
pub(crate) async fn probe_ping(socket_path: &Path, timeout: Duration) -> bool {
    let Ok(client) = DaemonClient::connect(socket_path).await else {
        return false;
    };
    let mut client = client.with_timeout(timeout);
    matches!(client.ping().await, Ok(res) if res.pong)
}

/// Spawns `exe_path server run --daemonized` detached on macOS without calling `fork()` in Tokio.
///
/// Uses `Command::new(exe_path)` with `process_group(0)` (`posix_spawn` on macOS), redirects
/// stdin to `/dev/null` and stdout/stderr to `<log_dir>/daemon.log`, and polls `server.ping`
/// until the daemon is ready or `timeout` elapses.
pub async fn spawn_detached_daemon(
    exe_path: &Path,
    paths: &RuntimePaths,
    socket_override: Option<&Path>,
    timeout: Duration,
) -> Result<ServerStatusResult, CoreError> {
    spawn_detached_daemon_with_env(exe_path, paths, socket_override, timeout, &BTreeMap::new())
        .await
}

/// Spawns a detached daemon and overlays `extra_env` onto the inherited environment.
///
/// `PATH` in `extra_env` replaces the parent `PATH` so a Finder-launched app can hand the
/// daemon the login shell's search path.
pub async fn spawn_detached_daemon_with_env(
    exe_path: &Path,
    paths: &RuntimePaths,
    socket_override: Option<&Path>,
    timeout: Duration,
    extra_env: &BTreeMap<String, String>,
) -> Result<ServerStatusResult, CoreError> {
    paths.ensure_dirs()?;

    let log_path = paths.daemon_log_path();
    let stdout_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let stderr_log = stdout_log.try_clone()?;

    let mut cmd = Command::new(exe_path);
    if let Some(sock) = socket_override {
        cmd.arg("--socket").arg(sock);
    }
    cmd.args(["server", "run", "--daemonized"]);
    cmd.env(ENV_WELLS_SOCKET, &paths.socket_path);
    cmd.env(ENV_WELLS_STATE_DIR, &paths.state_dir);
    cmd.env(ENV_WELLS_LOG_DIR, &paths.log_dir);
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(stdout_log));
    cmd.stderr(Stdio::from(stderr_log));
    cmd.process_group(0);

    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + timeout;

    loop {
        if let Ok(client) = DaemonClient::connect(&paths.socket_path).await {
            let mut client = client.with_timeout(Duration::from_millis(500));
            if let Ok(ping) = client.ping().await
                && ping.pong
                && let Ok(status) = client.status().await
            {
                reap_when_exited(child);
                return Ok(status);
            }
        }

        if let Some(exit_status) = child.try_wait()? {
            // Another concurrent `server start` may have won the bind race.
            if let Some(status) =
                probe_daemon(&paths.socket_path, Duration::from_millis(500)).await?
            {
                return Ok(status);
            }
            return Err(CoreError::DaemonExitedEarly {
                status: exit_status.to_string(),
                log_path,
            });
        }

        if Instant::now() >= deadline {
            return Err(CoreError::DaemonStartTimeout {
                socket_path: paths.socket_path.clone(),
                timeout_ms: timeout.as_millis() as u64,
                log_path,
            });
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for a detached daemon child on a background thread so a long-lived parent (the app)
/// never keeps an exited daemon as a zombie that still looks alive to `kill(pid, 0)`.
fn reap_when_exited(mut child: std::process::Child) {
    std::thread::spawn(move || {
        if let Err(err) = child.wait() {
            eprintln!("wells: could not reap daemon process {}: {err}", child.id());
        }
    });
}

/// Ensures a daemon is running on `paths.socket_path` (idempotent).
///
/// If a live daemon already responds to `server.status`, returns its status immediately.
/// Otherwise spawns a detached daemon when `autostart` is `true`, or returns
/// [`CoreError::DaemonNotRunning`] when `autostart` is `false`.
pub async fn ensure_running(
    exe_path: &Path,
    paths: &RuntimePaths,
    socket_override: Option<&Path>,
    autostart: bool,
) -> Result<ServerStatusResult, CoreError> {
    ensure_running_with_env(
        exe_path,
        paths,
        socket_override,
        autostart,
        &BTreeMap::new(),
    )
    .await
}

/// Like [`ensure_running`], overlaying `extra_env` when a daemon must be spawned.
pub async fn ensure_running_with_env(
    exe_path: &Path,
    paths: &RuntimePaths,
    socket_override: Option<&Path>,
    autostart: bool,
    extra_env: &BTreeMap<String, String>,
) -> Result<ServerStatusResult, CoreError> {
    if let Some(status) = probe_daemon(&paths.socket_path, Duration::from_millis(500)).await? {
        return Ok(status);
    }

    if !autostart {
        return Err(CoreError::DaemonNotRunning {
            socket_path: paths.socket_path.clone(),
        });
    }

    spawn_detached_daemon_with_env(
        exe_path,
        paths,
        socket_override,
        DEFAULT_START_TIMEOUT,
        extra_env,
    )
    .await
}

/// Gracefully stops the daemon at `paths.socket_path` and waits for exit + socket/PID cleanup.
///
/// If no daemon is running, cleans up any dead stale socket/PID files and returns
/// `StopOutcome { stopped: false, was_running: false, .. }`.
pub async fn stop_daemon(
    paths: &RuntimePaths,
    force: bool,
    timeout: Duration,
) -> Result<StopOutcome, CoreError> {
    let socket_display = paths.socket_path.to_string_lossy().into_owned();

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client.with_timeout(timeout),
        Err(CoreError::DaemonNotRunning { .. }) => {
            cleanup_dead_stale_files(paths)?;
            return Ok(StopOutcome {
                stopped: false,
                was_running: false,
                pid: None,
                socket_path: socket_display,
            });
        }
        Err(err) => return Err(err),
    };

    let pid = client.status().await.ok().map(|s| s.pid);
    let _ = client.shutdown(force).await?;
    drop(client);

    let deadline = Instant::now() + timeout;
    loop {
        let socket_gone = fs::symlink_metadata(&paths.socket_path).is_err();
        let pid_file_gone = fs::symlink_metadata(&paths.pid_path).is_err();
        let process_gone = pid.is_none_or(|p| !is_process_alive(p));

        if socket_gone && pid_file_gone && process_gone {
            return Ok(StopOutcome {
                stopped: true,
                was_running: true,
                pid,
                socket_path: socket_display,
            });
        }

        if Instant::now() >= deadline {
            return Err(CoreError::DaemonStopTimeout {
                socket_path: paths.socket_path.clone(),
                timeout_ms: timeout.as_millis() as u64,
            });
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn cleanup_dead_stale_files(paths: &RuntimePaths) -> Result<(), CoreError> {
    let socket_exists = fs::symlink_metadata(&paths.socket_path).is_ok();
    let pid_exists = fs::symlink_metadata(&paths.pid_path).is_ok();
    if !socket_exists && !pid_exists {
        return Ok(());
    }

    match inspect_pid_file(&paths.pid_path)? {
        PidStatus::Alive(_) => Ok(()),
        PidStatus::Missing | PidStatus::Dead(_) | PidStatus::Corrupt => {
            if socket_exists {
                match fs::remove_file(&paths.socket_path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => return Err(CoreError::Io(err)),
                }
            }
            if pid_exists {
                remove_pid_file(&paths.pid_path)?;
            }
            Ok(())
        }
    }
}

fn is_socket_unreachable_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset
    ) || matches!(
        err.raw_os_error(),
        Some(libc::ENOTSOCK | libc::EPROTOTYPE | libc::ECONNREFUSED | libc::ENOENT)
    )
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;

    #[tokio::test]
    async fn mismatched_response_id_is_not_a_successful_ping() {
        let (client_sock, server_sock) = UnixStream::pair().expect("socketpair");
        let mut client =
            DaemonClient::from_stream(client_sock).with_timeout(Duration::from_secs(2));
        let server = tokio::spawn(async move {
            let (read, mut write) = server_sock.into_split();
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read request");
            let body = r#"{"jsonrpc":"2.0","id":999,"result":{"pong":true,"protocol_version":"0","server_version":"0","timestamp_ms":0}}"#;
            write
                .write_all(format!("{body}\n").as_bytes())
                .await
                .expect("write mismatched response");
            write.flush().await.expect("flush");
        });

        let err = client.ping().await.expect_err("mismatched id must fail");
        assert!(
            matches!(err, CoreError::ResponseIdMismatch { expected: 1, .. }),
            "{err:?}"
        );
        server.await.expect("server task");
    }
}

//! CLI handlers for `wells transport stdio` and `wells exec` (F45, ADR-0025).

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use clap::Subcommand;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use wells_core::{
    DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_SSH_CONNECT_TIMEOUT_SECS, DEFAULT_STREAM_CHUNK_BYTES,
    ExecOutcome, ExecRequest, LOCAL_MACHINE_ALIAS, MachineRegistry, RuntimePaths,
    StdioTransportClient, TRANSPORT_EXIT_CODE_INVALID_COMMAND, TransportError,
    build_machine_transport_command, exec_local_noninteractive, machines_registry_path,
    parse_transport_command_args, serve_stdio_transport, validate_exec_argv,
};

#[derive(Debug, Subcommand)]
pub enum TransportCommand {
    /// Serve the framed stdio transport protocol on stdin/stdout (non-interactive remote endpoint).
    Stdio,
}

#[derive(Debug, Clone)]
pub struct ExecCommandArgs {
    pub machine: Option<String>,
    pub transport_cmd: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<String>,
    pub timeout_ms: Option<u64>,
    pub json: bool,
    pub command: Vec<String>,
}

/// Async stdin reader backed by a dedicated `poll(STDIN_FILENO, cancel_fd)` thread so dropping
/// the reader (e.g. when a command exits before stdin hits EOF) terminates immediately without
/// blocking Tokio runtime shutdown.
struct CancelableStdin {
    rx: Option<mpsc::Receiver<io::Result<Vec<u8>>>>,
    pending: Vec<u8>,
    offset: usize,
    cancel_write: Option<OwnedFd>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CancelableStdin {
    fn spawn() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element stack buffer for `pipe(2)`.
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe(2)` succeeded and returned two newly allocated file descriptors.
        let cancel_read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let cancel_write = unsafe { OwnedFd::from_raw_fd(fds[1]) };

        let (tx, rx) = mpsc::channel::<io::Result<Vec<u8>>>(16);

        let handle = std::thread::Builder::new()
            .name("wells-stdin-reader".to_owned())
            .spawn(move || {
                let mut stdin = io::stdin();
                let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
                let cancel_fd = cancel_read.as_raw_fd();
                loop {
                    let mut poll_fds = [
                        libc::pollfd {
                            fd: libc::STDIN_FILENO,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: cancel_fd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    // SAFETY: `poll_fds` is a valid 2-element array of `pollfd`.
                    let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
                    if ready < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == ErrorKind::Interrupted {
                            continue;
                        }
                        let _ = tx.blocking_send(Err(err));
                        break;
                    }
                    if poll_fds[1].revents != 0 {
                        break;
                    }
                    if poll_fds[0].revents & libc::POLLNVAL != 0 {
                        break;
                    }
                    if poll_fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                        match stdin.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                            Err(err) => {
                                let _ = tx.blocking_send(Err(err));
                                break;
                            }
                        }
                    }
                }
                drop(cancel_read);
            })?;

        Ok(Self {
            rx: Some(rx),
            pending: Vec::new(),
            offset: 0,
            cancel_write: Some(cancel_write),
            handle: Some(handle),
        })
    }
}

impl AsyncRead for CancelableStdin {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.offset < self.pending.len() {
            let remaining = &self.pending[self.offset..];
            let to_copy = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..to_copy]);
            self.offset += to_copy;
            if self.offset >= self.pending.len() {
                self.pending.clear();
                self.offset = 0;
            }
            return Poll::Ready(Ok(()));
        }

        let Some(ref mut rx) = self.rx else {
            return Poll::Ready(Ok(()));
        };

        match rx.poll_recv(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(Ok(())),
            Poll::Ready(Some(Err(err))) => Poll::Ready(Err(err)),
            Poll::Ready(Some(Ok(chunk))) => {
                if chunk.is_empty() {
                    return Poll::Ready(Ok(()));
                }
                let to_copy = chunk.len().min(buf.remaining());
                buf.put_slice(&chunk[..to_copy]);
                if to_copy < chunk.len() {
                    self.pending = chunk;
                    self.offset = to_copy;
                }
                Poll::Ready(Ok(()))
            }
        }
    }
}

impl Drop for CancelableStdin {
    fn drop(&mut self) {
        // Drop receiver first so any in-flight `blocking_send` unblocks immediately.
        drop(self.rx.take());
        // Close write end of self-pipe to wake `poll()` with POLLHUP.
        drop(self.cancel_write.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Default)]
struct SharedBufferWriter {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl SharedBufferWriter {
    fn take_bytes(&self) -> Vec<u8> {
        let mut guard = self.buf.lock().expect("buffer mutex poisoned");
        std::mem::take(&mut *guard)
    }
}

impl AsyncWrite for SharedBufferWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut guard = self.buf.lock().expect("buffer mutex poisoned");
        guard.extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn spawn_signal_cancel_channel() -> watch::Receiver<bool> {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                let _ = cancel_tx.send(true);
            }
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                let _ = cancel_tx.send(true);
            }
        }
    });
    cancel_rx
}

fn parse_env_pairs(raw: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for entry in raw {
        let Some((key, value)) = entry.split_once('=') else {
            return Err(format!("invalid --env {entry:?}: expected KEY=VALUE"));
        };
        if key.is_empty() || key.bytes().any(|b| b == 0) || value.bytes().any(|b| b == 0) {
            return Err(format!(
                "invalid --env {entry:?}: key must be non-empty and values must not contain NUL"
            ));
        }
        env.insert(key.to_owned(), value.to_owned());
    }
    Ok(env)
}

/// Runs `wells transport <subcommand>`.
pub fn run_transport_command(action: TransportCommand) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        TransportCommand::Stdio => runtime.block_on(async {
            let stdin = match CancelableStdin::spawn() {
                Ok(reader) => reader,
                Err(err) => {
                    eprintln!("error: failed to initialize stdio reader: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let stdout = tokio::io::stdout();
            match serve_stdio_transport(stdin, stdout).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error [{}]: {err}", err.kind_code());
                    ExitCode::from(err.cli_exit_code())
                }
            }
        }),
    }
}

/// Runs `wells exec`.
pub fn run_exec_command(socket_override: Option<PathBuf>, args: ExecCommandArgs) -> ExitCode {
    if let Err(err) = validate_exec_argv(&args.command) {
        return emit_exec_error(args.json, &err);
    }

    let env = match parse_env_pairs(&args.env) {
        Ok(map) => map,
        Err(reason) => {
            let err = TransportError::InvalidCommand { reason };
            return emit_exec_error(args.json, &err);
        }
    };

    let cwd = match args.cwd {
        Some(path) => match path.into_os_string().into_string() {
            Ok(s) => Some(s),
            Err(_) => {
                let err = TransportError::InvalidCommand {
                    reason: "--cwd must be valid UTF-8".to_owned(),
                };
                return emit_exec_error(args.json, &err);
            }
        },
        None => None,
    };

    let request = ExecRequest {
        argv: args.command,
        cwd,
        env,
    };

    enum ExecTarget {
        Local,
        Transport {
            mode: &'static str,
            machine: Option<String>,
            argv: Vec<String>,
        },
    }

    let target = if !args.transport_cmd.is_empty() {
        match parse_transport_command_args(&args.transport_cmd) {
            Ok(argv) => ExecTarget::Transport {
                mode: "transport_cmd",
                machine: None,
                argv,
            },
            Err(err) => return emit_exec_error(args.json, &err),
        }
    } else if let Some(machine_alias) = args.machine {
        if machine_alias.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) {
            ExecTarget::Local
        } else {
            let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
                Ok(p) => p,
                Err(err) => {
                    let terr = TransportError::InvalidCommand {
                        reason: err.to_string(),
                    };
                    return emit_exec_error(args.json, &terr);
                }
            };
            let reg_path = machines_registry_path(&paths);
            let registry = match MachineRegistry::load(&reg_path) {
                Ok(reg) => reg,
                Err(err) => {
                    let terr = TransportError::InvalidCommand {
                        reason: err.to_string(),
                    };
                    return emit_exec_error(args.json, &terr);
                }
            };
            let Some(config) = registry.get(&machine_alias) else {
                let terr = TransportError::InvalidCommand {
                    reason: format!(
                        "machine {machine_alias:?} not found (register it with `wells machine add`)"
                    ),
                };
                return emit_exec_error(args.json, &terr);
            };
            match build_machine_transport_command(config, DEFAULT_SSH_CONNECT_TIMEOUT_SECS) {
                Ok(argv) => ExecTarget::Transport {
                    mode: "machine",
                    machine: Some(config.alias.clone()),
                    argv,
                },
                Err(err) => return emit_exec_error(args.json, &err),
            }
        }
    } else {
        ExecTarget::Local
    };

    let timeout = args.timeout_ms.map(Duration::from_millis);
    let as_json = args.json;

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(async move {
        let cancel_rx = spawn_signal_cancel_channel();
        let stdin = match CancelableStdin::spawn() {
            Ok(reader) => reader,
            Err(err) => {
                let terr = TransportError::Io(err);
                return emit_exec_error(as_json, &terr);
            }
        };

        let (mode, machine, result, captured) = match target {
            ExecTarget::Local => {
                if as_json {
                    let out_buf = SharedBufferWriter::default();
                    let err_buf = SharedBufferWriter::default();
                    let res = exec_local_noninteractive(
                        &request,
                        Some(stdin),
                        out_buf.clone(),
                        err_buf.clone(),
                        timeout,
                        cancel_rx,
                    )
                    .await;
                    (
                        "local",
                        None,
                        res,
                        Some((out_buf.take_bytes(), err_buf.take_bytes())),
                    )
                } else {
                    let res = exec_local_noninteractive(
                        &request,
                        Some(stdin),
                        tokio::io::stdout(),
                        tokio::io::stderr(),
                        timeout,
                        cancel_rx,
                    )
                    .await;
                    ("local", None, res, None)
                }
            }
            ExecTarget::Transport {
                mode,
                machine,
                argv,
            } => {
                let handshake_timeout = timeout
                    .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                    .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
                let client = match StdioTransportClient::spawn(&argv, handshake_timeout).await {
                    Ok(c) => c,
                    Err(err) => return emit_exec_error(as_json, &err),
                };

                if as_json {
                    let out_buf = SharedBufferWriter::default();
                    let err_buf = SharedBufferWriter::default();
                    let res = client
                        .exec(
                            request,
                            Some(stdin),
                            out_buf.clone(),
                            err_buf.clone(),
                            timeout,
                            cancel_rx,
                        )
                        .await;
                    (
                        mode,
                        machine,
                        res,
                        Some((out_buf.take_bytes(), err_buf.take_bytes())),
                    )
                } else {
                    let res = client
                        .exec(
                            request,
                            Some(stdin),
                            tokio::io::stdout(),
                            tokio::io::stderr(),
                            timeout,
                            cancel_rx,
                        )
                        .await;
                    (mode, machine, res, None)
                }
            }
        };

        match result {
            Ok(outcome) => emit_exec_outcome(as_json, mode, machine.as_deref(), &outcome, captured),
            Err(err) => emit_exec_error(as_json, &err),
        }
    })
}

fn emit_exec_outcome(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    outcome: &ExecOutcome,
    captured: Option<(Vec<u8>, Vec<u8>)>,
) -> ExitCode {
    if as_json {
        let (stdout_bytes, stderr_bytes) = captured.unwrap_or_default();
        let payload = json!({
            "ok": outcome.success(),
            "mode": mode,
            "machine": machine,
            "exit_code": outcome.exit_code,
            "signal": outcome.signal,
            "cancelled": outcome.cancelled,
            "timed_out": outcome.timed_out,
            "stdout": String::from_utf8_lossy(&stdout_bytes),
            "stdout_bytes": stdout_bytes.len(),
            "stderr": String::from_utf8_lossy(&stderr_bytes),
            "stderr_bytes": stderr_bytes.len(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("exec JSON serialization")
        );
    }
    ExitCode::from(outcome.cli_exit_code())
}

fn emit_exec_error(as_json: bool, err: &TransportError) -> ExitCode {
    if as_json {
        let mut obj = serde_json::Map::new();
        obj.insert("ok".to_owned(), json!(false));
        obj.insert("error_kind".to_owned(), json!(err.kind_code()));
        obj.insert("error".to_owned(), json!(err.to_string()));
        if let TransportError::VersionMismatch { local, remote, .. } = err {
            obj.insert("local_version".to_owned(), json!(local));
            obj.insert("remote_version".to_owned(), json!(remote));
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::Value::Object(obj))
                .expect("exec error JSON serialization")
        );
    } else {
        eprintln!("error [{}]: {err}", err.kind_code());
    }
    let code = err.cli_exit_code();
    debug_assert!(code != 0 || code == TRANSPORT_EXIT_CODE_INVALID_COMMAND);
    ExitCode::from(code)
}

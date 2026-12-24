//! CLI handlers for `wells file` (read, send, write, replace, stage-attachment) (F46, ADR-0026).

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use clap::Subcommand;
use serde_json::json;
use tokio::io::AsyncWrite;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use wells_core::{
    DEFAULT_ATTACHMENT_MAX_BYTES, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_SSH_CONNECT_TIMEOUT_SECS,
    DEFAULT_TUNNEL_ENSURE_TIMEOUT, DaemonClient, FileOpRequest, FileOpResponse, FileReadMeta,
    FileReplaceResult, FileWorkflowError, FileWriteResult, LOCAL_MACHINE_ALIAS, MachineRegistry,
    OverwritePreview, ReplaceOrPreview, RuntimePaths, StagedAttachment, StdioTransportClient,
    TransportError, WriteOptions, WriteOrPreview, build_machine_transport_command, encode_base64,
    ensure_machine_tunnel, ensure_running, hash_file_sha256, local_read_file, local_replace_file,
    local_stage_attachment_from_reader, local_write_file_bytes, local_write_file_from_reader,
    machines_registry_path, parse_transport_command_args, resolve_socket_for_target,
    sanitize_attachment_filename, sha256_hex, tunnel_connect_timeout_from_env,
    validate_expected_sha256, validate_file_path,
};
use wells_protocol::SessionDeliverParams;

#[derive(Debug, Subcommand)]
pub enum FileCommand {
    /// Read bytes or UTF-8 text from a file locally or on a target machine, returning its exact SHA-256 snapshot.
    Read {
        /// Explicit absolute target file path (or relative path when `--cwd` is provided).
        path: String,

        /// Read from a registered remote machine (or `local`) via its trusted stdio transport.
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Explicit absolute working directory on the target machine used to resolve a relative PATH.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Byte offset to start reading from (default 0).
        #[arg(long, value_name = "N", default_value_t = 0)]
        offset: u64,

        /// Maximum number of bytes to read.
        #[arg(long, value_name = "N")]
        limit: Option<u64>,

        /// Abort after MS milliseconds.
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output machine-readable JSON (includes `sha256`, `size`, `mtime_ms`, and content).
        #[arg(long)]
        json: bool,
    },

    /// Stream a local file to a target machine atomically with optional preview and optimistic concurrency.
    Send {
        /// Local source file path to transfer.
        local_src: PathBuf,

        /// Explicit absolute destination path on the target machine (or relative with `--cwd`).
        dest_path: String,

        /// Target registered remote machine (or `local`).
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Explicit absolute working directory on the target machine used to resolve a relative DEST_PATH.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Dry-run overwrite preview (shows target existence, SHA-256, size delta, and diff without modifying target).
        #[arg(long)]
        preview: bool,

        /// Require the existing destination file's SHA-256 to match HEX before committing.
        #[arg(long, value_name = "HEX")]
        expected_sha256: Option<String>,

        /// Allow overwriting an existing destination file without `--expected-sha256`.
        #[arg(long)]
        force: bool,

        /// Create missing parent directories on the target machine before writing.
        #[arg(long)]
        create_parents: bool,

        /// Abort after MS milliseconds.
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Atomically write content (from `--content`, `--from-file`, or stdin) to a local or remote file.
    Write {
        /// Explicit absolute target file path (or relative with `--cwd`).
        path: String,

        /// Target registered remote machine (or `local`).
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Explicit absolute working directory on the target machine used to resolve a relative PATH.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Literal UTF-8 text content to write (conflicts with `--from-file`; omit both to read stdin).
        #[arg(long, value_name = "STR", conflicts_with = "from_file")]
        content: Option<String>,

        /// Read bytes from a local file to write (conflicts with `--content`; omit both to read stdin).
        #[arg(long, value_name = "FILE", conflicts_with = "content")]
        from_file: Option<PathBuf>,

        /// Dry-run overwrite preview without modifying the target file.
        #[arg(long)]
        preview: bool,

        /// Require the existing target file's SHA-256 to match HEX before committing.
        #[arg(long, value_name = "HEX")]
        expected_sha256: Option<String>,

        /// Fail if the target file already exists.
        #[arg(long, conflicts_with = "expected_sha256")]
        create_only: bool,

        /// Create missing parent directories before writing.
        #[arg(long)]
        create_parents: bool,

        /// Abort after MS milliseconds.
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Atomically replace an exact substring in a UTF-8 file with uniqueness checks and preview.
    Replace {
        /// Explicit absolute target file path (or relative with `--cwd`).
        path: String,

        /// Exact text to find and replace.
        #[arg(long, value_name = "EXACT")]
        old: String,

        /// Replacement text.
        #[arg(long, value_name = "REPLACEMENT")]
        new: String,

        /// Target registered remote machine (or `local`).
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Explicit absolute working directory on the target machine used to resolve a relative PATH.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Require the target file's SHA-256 to match HEX before committing.
        #[arg(long, value_name = "HEX")]
        expected_sha256: Option<String>,

        /// Dry-run replacement preview without modifying the target file.
        #[arg(long)]
        preview: bool,

        /// Replace all occurrences instead of requiring a single unambiguous match.
        #[arg(long)]
        all: bool,

        /// Abort after MS milliseconds.
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Stage a local image or file attachment into a target machine's private `0700`/`0600` directory.
    StageAttachment {
        /// Local image or file path to stage.
        local_file: PathBuf,

        /// Target registered remote machine (or `local`).
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Target session (name, ID, prefix, or `<machine>:<session>`) used with `--paste`.
        #[arg(long, value_name = "TARGET")]
        session: Option<String>,

        /// Deliver the shell-escaped remote staged path into `--session` via `session.deliver`.
        #[arg(long)]
        paste: bool,

        /// Maximum attachment size in bytes (default 16 MiB).
        #[arg(long, value_name = "BYTES", default_value_t = DEFAULT_ATTACHMENT_MAX_BYTES)]
        max_bytes: u64,

        /// Abort after MS milliseconds.
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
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

enum FileTarget {
    Local,
    Transport {
        mode: &'static str,
        machine: Option<String>,
        argv: Vec<String>,
    },
}

impl FileTarget {
    fn mode(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Transport { mode, .. } => mode,
        }
    }

    fn machine(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Transport { machine, .. } => machine.as_deref(),
        }
    }
}

fn resolve_file_target(
    socket_override: Option<&Path>,
    machine: Option<String>,
    transport_cmd: Vec<String>,
) -> Result<FileTarget, FileWorkflowError> {
    if !transport_cmd.is_empty() {
        let argv = parse_transport_command_args(&transport_cmd)?;
        return Ok(FileTarget::Transport {
            mode: "transport_cmd",
            machine: None,
            argv,
        });
    }
    if let Some(alias) = machine {
        if alias.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) {
            return Ok(FileTarget::Local);
        }
        let paths = RuntimePaths::resolve(socket_override).map_err(|err| {
            FileWorkflowError::InvalidInput {
                reason: err.to_string(),
            }
        })?;
        let reg_path = machines_registry_path(&paths);
        let registry =
            MachineRegistry::load(&reg_path).map_err(|err| FileWorkflowError::InvalidInput {
                reason: err.to_string(),
            })?;
        let Some(config) = registry.get(&alias) else {
            return Err(FileWorkflowError::InvalidInput {
                reason: format!(
                    "machine {alias:?} not found (register it with `wells machine add`)"
                ),
            });
        };
        let argv = build_machine_transport_command(config, DEFAULT_SSH_CONNECT_TIMEOUT_SECS)?;
        return Ok(FileTarget::Transport {
            mode: "machine",
            machine: Some(config.alias.clone()),
            argv,
        });
    }
    Ok(FileTarget::Local)
}

fn cwd_to_string(cwd: Option<PathBuf>) -> Result<Option<String>, FileWorkflowError> {
    match cwd {
        Some(path) => path.into_os_string().into_string().map(Some).map_err(|_| {
            FileWorkflowError::AmbiguousPath {
                path: "<non-utf8>".to_owned(),
                reason: "--cwd must be valid UTF-8".to_owned(),
            }
        }),
        None => Ok(None),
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

/// Entrypoint for `wells file <subcommand>`.
pub fn run_file_command(
    socket_override: Option<PathBuf>,
    autostart: bool,
    action: FileCommand,
) -> ExitCode {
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

    runtime.block_on(handle_file_command(socket_override, autostart, action))
}

async fn handle_file_command(
    socket_override: Option<PathBuf>,
    autostart: bool,
    action: FileCommand,
) -> ExitCode {
    match action {
        FileCommand::Read {
            path,
            machine,
            transport_cmd,
            cwd,
            offset,
            limit,
            timeout_ms,
            json: as_json,
        } => {
            handle_read(
                socket_override.as_deref(),
                path,
                machine,
                transport_cmd,
                cwd,
                offset,
                limit,
                timeout_ms,
                as_json,
            )
            .await
        }
        FileCommand::Send {
            local_src,
            dest_path,
            machine,
            transport_cmd,
            cwd,
            preview,
            expected_sha256,
            force,
            create_parents,
            timeout_ms,
            json: as_json,
        } => {
            handle_send(
                socket_override.as_deref(),
                local_src,
                dest_path,
                machine,
                transport_cmd,
                cwd,
                preview,
                expected_sha256,
                force,
                create_parents,
                timeout_ms,
                as_json,
            )
            .await
        }
        FileCommand::Write {
            path,
            machine,
            transport_cmd,
            cwd,
            content,
            from_file,
            preview,
            expected_sha256,
            create_only,
            create_parents,
            timeout_ms,
            json: as_json,
        } => {
            handle_write(
                socket_override.as_deref(),
                path,
                machine,
                transport_cmd,
                cwd,
                content,
                from_file,
                preview,
                expected_sha256,
                create_only,
                create_parents,
                timeout_ms,
                as_json,
            )
            .await
        }
        FileCommand::Replace {
            path,
            old,
            new,
            machine,
            transport_cmd,
            cwd,
            expected_sha256,
            preview,
            all,
            timeout_ms,
            json: as_json,
        } => {
            handle_replace(
                socket_override.as_deref(),
                path,
                old,
                new,
                machine,
                transport_cmd,
                cwd,
                expected_sha256,
                preview,
                all,
                timeout_ms,
                as_json,
            )
            .await
        }
        FileCommand::StageAttachment {
            local_file,
            machine,
            transport_cmd,
            session,
            paste,
            max_bytes,
            timeout_ms,
            json: as_json,
        } => {
            handle_stage_attachment(
                socket_override.as_deref(),
                autostart,
                local_file,
                machine,
                transport_cmd,
                session,
                paste,
                max_bytes,
                timeout_ms,
                as_json,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_read(
    socket_override: Option<&Path>,
    path: String,
    machine: Option<String>,
    transport_cmd: Vec<String>,
    cwd: Option<PathBuf>,
    offset: u64,
    limit: Option<u64>,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    let cwd_str = match cwd_to_string(cwd) {
        Ok(s) => s,
        Err(err) => return emit_file_error(as_json, &err),
    };
    if let Err(err) = validate_file_path(&path, cwd_str.as_deref().map(Path::new)) {
        return emit_file_error(as_json, &err);
    }

    let target = match resolve_file_target(socket_override, machine, transport_cmd) {
        Ok(t) => t,
        Err(err) => return emit_file_error(as_json, &err),
    };

    let (meta, bytes) = match &target {
        FileTarget::Local => {
            match local_read_file(&path, cwd_str.as_deref().map(Path::new), offset, limit) {
                Ok(res) => (res.meta, res.bytes),
                Err(err) => return emit_file_error(as_json, &err),
            }
        }
        FileTarget::Transport { argv, .. } => {
            let timeout = timeout_ms.map(Duration::from_millis);
            let handshake_timeout = timeout
                .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                Ok(c) => c,
                Err(err) => return emit_file_error(as_json, &FileWorkflowError::Transport(err)),
            };
            let cancel_rx = spawn_signal_cancel_channel();
            let buf = SharedBufferWriter::default();
            let req = FileOpRequest::Read {
                path,
                cwd: cwd_str,
                offset,
                limit,
            };
            let resp = match client
                .file_op(
                    req,
                    Option::<tokio::io::Empty>::None,
                    buf.clone(),
                    timeout,
                    cancel_rx,
                )
                .await
            {
                Ok(r) => r,
                Err(err) => return emit_file_error(as_json, &err),
            };
            match resp {
                FileOpResponse::Read(meta) => (meta, buf.take_bytes()),
                other => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Transport(TransportError::ProtocolError {
                            message: format!("unexpected FileOpResponse for read: {other:?}"),
                        }),
                    );
                }
            }
        }
    };

    emit_read_result(as_json, target.mode(), target.machine(), &meta, &bytes)
}

#[allow(clippy::too_many_arguments)]
async fn handle_send(
    socket_override: Option<&Path>,
    local_src: PathBuf,
    dest_path: String,
    machine: Option<String>,
    transport_cmd: Vec<String>,
    cwd: Option<PathBuf>,
    preview: bool,
    expected_sha256: Option<String>,
    force: bool,
    create_parents: bool,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    let cwd_str = match cwd_to_string(cwd) {
        Ok(s) => s,
        Err(err) => return emit_file_error(as_json, &err),
    };
    if let Err(err) = validate_file_path(&dest_path, cwd_str.as_deref().map(Path::new)) {
        return emit_file_error(as_json, &err);
    }
    let normalized_expected = match expected_sha256.as_deref() {
        Some(hex) => match validate_expected_sha256(hex) {
            Ok(h) => Some(h),
            Err(err) => return emit_file_error(as_json, &err),
        },
        None => None,
    };

    let (upload_sha, upload_size) = match hash_file_sha256(&local_src) {
        Ok(pair) => pair,
        Err(err) => return emit_file_error(as_json, &err),
    };

    let target = match resolve_file_target(socket_override, machine, transport_cmd) {
        Ok(t) => t,
        Err(err) => return emit_file_error(as_json, &err),
    };

    let require_overwrite_guard = !force && normalized_expected.is_none();

    match &target {
        FileTarget::Local => {
            let file = match fs::File::open(&local_src) {
                Ok(f) => f,
                Err(err) => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Io {
                            path: Some(local_src.display().to_string()),
                            message: err.to_string(),
                        },
                    );
                }
            };
            let opts = WriteOptions {
                expected_sha256: normalized_expected,
                create_only: false,
                create_parents,
                require_overwrite_guard,
            };
            match local_write_file_from_reader(
                &dest_path,
                cwd_str.as_deref().map(Path::new),
                file,
                &opts,
                preview,
            ) {
                Ok(WriteOrPreview::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(WriteOrPreview::Written(w)) => {
                    emit_write_result(as_json, target.mode(), target.machine(), &w)
                }
                Err(err) => emit_file_error(as_json, &err),
            }
        }
        FileTarget::Transport { argv, .. } => {
            let file = match tokio::fs::File::open(&local_src).await {
                Ok(f) => f,
                Err(err) => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Io {
                            path: Some(local_src.display().to_string()),
                            message: err.to_string(),
                        },
                    );
                }
            };
            let timeout = timeout_ms.map(Duration::from_millis);
            let handshake_timeout = timeout
                .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                Ok(c) => c,
                Err(err) => return emit_file_error(as_json, &FileWorkflowError::Transport(err)),
            };
            let cancel_rx = spawn_signal_cancel_channel();
            let req = FileOpRequest::Write {
                path: dest_path,
                cwd: cwd_str,
                expected_sha256: normalized_expected,
                create_only: false,
                create_parents,
                require_overwrite_guard,
                preview,
                upload_size: Some(upload_size),
                upload_sha256: Some(upload_sha),
            };
            match client
                .file_op(req, Some(file), tokio::io::sink(), timeout, cancel_rx)
                .await
            {
                Ok(FileOpResponse::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(FileOpResponse::Write(w)) => {
                    emit_write_result(as_json, target.mode(), target.machine(), &w)
                }
                Ok(other) => emit_file_error(
                    as_json,
                    &FileWorkflowError::Transport(TransportError::ProtocolError {
                        message: format!("unexpected FileOpResponse for send: {other:?}"),
                    }),
                ),
                Err(err) => emit_file_error(as_json, &err),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_write(
    socket_override: Option<&Path>,
    path: String,
    machine: Option<String>,
    transport_cmd: Vec<String>,
    cwd: Option<PathBuf>,
    content: Option<String>,
    from_file: Option<PathBuf>,
    preview: bool,
    expected_sha256: Option<String>,
    create_only: bool,
    create_parents: bool,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    let cwd_str = match cwd_to_string(cwd) {
        Ok(s) => s,
        Err(err) => return emit_file_error(as_json, &err),
    };
    if let Err(err) = validate_file_path(&path, cwd_str.as_deref().map(Path::new)) {
        return emit_file_error(as_json, &err);
    }
    let normalized_expected = match expected_sha256.as_deref() {
        Some(hex) => match validate_expected_sha256(hex) {
            Ok(h) => Some(h),
            Err(err) => return emit_file_error(as_json, &err),
        },
        None => None,
    };

    let target = match resolve_file_target(socket_override, machine, transport_cmd) {
        Ok(t) => t,
        Err(err) => return emit_file_error(as_json, &err),
    };

    // Resolve payload source: `--from-file` streams directly from disk; `--content` or stdin
    // buffers the payload so we can compute exact upload_sha256/upload_size integrity metadata.
    if let Some(src_path) = from_file {
        let (upload_sha, upload_size) = match hash_file_sha256(&src_path) {
            Ok(pair) => pair,
            Err(err) => return emit_file_error(as_json, &err),
        };
        return match &target {
            FileTarget::Local => {
                let file = match fs::File::open(&src_path) {
                    Ok(f) => f,
                    Err(err) => {
                        return emit_file_error(
                            as_json,
                            &FileWorkflowError::Io {
                                path: Some(src_path.display().to_string()),
                                message: err.to_string(),
                            },
                        );
                    }
                };
                let opts = WriteOptions {
                    expected_sha256: normalized_expected,
                    create_only,
                    create_parents,
                    require_overwrite_guard: false,
                };
                match local_write_file_from_reader(
                    &path,
                    cwd_str.as_deref().map(Path::new),
                    file,
                    &opts,
                    preview,
                ) {
                    Ok(WriteOrPreview::Preview(p)) => {
                        emit_preview_result(as_json, target.mode(), target.machine(), &p)
                    }
                    Ok(WriteOrPreview::Written(w)) => {
                        emit_write_result(as_json, target.mode(), target.machine(), &w)
                    }
                    Err(err) => emit_file_error(as_json, &err),
                }
            }
            FileTarget::Transport { argv, .. } => {
                let file = match tokio::fs::File::open(&src_path).await {
                    Ok(f) => f,
                    Err(err) => {
                        return emit_file_error(
                            as_json,
                            &FileWorkflowError::Io {
                                path: Some(src_path.display().to_string()),
                                message: err.to_string(),
                            },
                        );
                    }
                };
                let timeout = timeout_ms.map(Duration::from_millis);
                let handshake_timeout = timeout
                    .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                    .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
                let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                    Ok(c) => c,
                    Err(err) => {
                        return emit_file_error(as_json, &FileWorkflowError::Transport(err));
                    }
                };
                let cancel_rx = spawn_signal_cancel_channel();
                let req = FileOpRequest::Write {
                    path,
                    cwd: cwd_str,
                    expected_sha256: normalized_expected,
                    create_only,
                    create_parents,
                    require_overwrite_guard: false,
                    preview,
                    upload_size: Some(upload_size),
                    upload_sha256: Some(upload_sha),
                };
                match client
                    .file_op(req, Some(file), tokio::io::sink(), timeout, cancel_rx)
                    .await
                {
                    Ok(FileOpResponse::Preview(p)) => {
                        emit_preview_result(as_json, target.mode(), target.machine(), &p)
                    }
                    Ok(FileOpResponse::Write(w)) => {
                        emit_write_result(as_json, target.mode(), target.machine(), &w)
                    }
                    Ok(other) => emit_file_error(
                        as_json,
                        &FileWorkflowError::Transport(TransportError::ProtocolError {
                            message: format!("unexpected FileOpResponse for write: {other:?}"),
                        }),
                    ),
                    Err(err) => emit_file_error(as_json, &err),
                }
            }
        };
    }

    let bytes: Vec<u8> = match content {
        Some(text) => text.into_bytes(),
        None => {
            let mut buf = Vec::new();
            if let Err(err) = io::stdin().read_to_end(&mut buf) {
                return emit_file_error(
                    as_json,
                    &FileWorkflowError::TransferInterrupted {
                        reason: format!("failed reading stdin: {err}"),
                    },
                );
            }
            buf
        }
    };

    match &target {
        FileTarget::Local => {
            let opts = WriteOptions {
                expected_sha256: normalized_expected,
                create_only,
                create_parents,
                require_overwrite_guard: false,
            };
            match local_write_file_bytes(
                &path,
                cwd_str.as_deref().map(Path::new),
                &bytes,
                &opts,
                preview,
            ) {
                Ok(WriteOrPreview::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(WriteOrPreview::Written(w)) => {
                    emit_write_result(as_json, target.mode(), target.machine(), &w)
                }
                Err(err) => emit_file_error(as_json, &err),
            }
        }
        FileTarget::Transport { argv, .. } => {
            let upload_size = bytes.len() as u64;
            let upload_sha = sha256_hex(&bytes);
            let timeout = timeout_ms.map(Duration::from_millis);
            let handshake_timeout = timeout
                .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                Ok(c) => c,
                Err(err) => return emit_file_error(as_json, &FileWorkflowError::Transport(err)),
            };
            let cancel_rx = spawn_signal_cancel_channel();
            let req = FileOpRequest::Write {
                path,
                cwd: cwd_str,
                expected_sha256: normalized_expected,
                create_only,
                create_parents,
                require_overwrite_guard: false,
                preview,
                upload_size: Some(upload_size),
                upload_sha256: Some(upload_sha),
            };
            match client
                .file_op(
                    req,
                    Some(std::io::Cursor::new(bytes)),
                    tokio::io::sink(),
                    timeout,
                    cancel_rx,
                )
                .await
            {
                Ok(FileOpResponse::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(FileOpResponse::Write(w)) => {
                    emit_write_result(as_json, target.mode(), target.machine(), &w)
                }
                Ok(other) => emit_file_error(
                    as_json,
                    &FileWorkflowError::Transport(TransportError::ProtocolError {
                        message: format!("unexpected FileOpResponse for write: {other:?}"),
                    }),
                ),
                Err(err) => emit_file_error(as_json, &err),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_replace(
    socket_override: Option<&Path>,
    path: String,
    old: String,
    new: String,
    machine: Option<String>,
    transport_cmd: Vec<String>,
    cwd: Option<PathBuf>,
    expected_sha256: Option<String>,
    preview: bool,
    all: bool,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    let cwd_str = match cwd_to_string(cwd) {
        Ok(s) => s,
        Err(err) => return emit_file_error(as_json, &err),
    };
    if let Err(err) = validate_file_path(&path, cwd_str.as_deref().map(Path::new)) {
        return emit_file_error(as_json, &err);
    }
    if old.is_empty() {
        return emit_file_error(
            as_json,
            &FileWorkflowError::InvalidInput {
                reason: "--old target string must not be empty".to_owned(),
            },
        );
    }
    let normalized_expected = match expected_sha256.as_deref() {
        Some(hex) => match validate_expected_sha256(hex) {
            Ok(h) => Some(h),
            Err(err) => return emit_file_error(as_json, &err),
        },
        None => None,
    };

    let target = match resolve_file_target(socket_override, machine, transport_cmd) {
        Ok(t) => t,
        Err(err) => return emit_file_error(as_json, &err),
    };

    match &target {
        FileTarget::Local => {
            match local_replace_file(
                &path,
                cwd_str.as_deref().map(Path::new),
                &old,
                &new,
                normalized_expected.as_deref(),
                preview,
                all,
            ) {
                Ok(ReplaceOrPreview::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(ReplaceOrPreview::Replaced(r)) => {
                    emit_replace_result(as_json, target.mode(), target.machine(), &r)
                }
                Err(err) => emit_file_error(as_json, &err),
            }
        }
        FileTarget::Transport { argv, .. } => {
            let timeout = timeout_ms.map(Duration::from_millis);
            let handshake_timeout = timeout
                .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                Ok(c) => c,
                Err(err) => return emit_file_error(as_json, &FileWorkflowError::Transport(err)),
            };
            let cancel_rx = spawn_signal_cancel_channel();
            let req = FileOpRequest::Replace {
                path,
                cwd: cwd_str,
                old,
                new,
                expected_sha256: normalized_expected,
                preview,
                replace_all: all,
            };
            match client
                .file_op(
                    req,
                    Option::<tokio::io::Empty>::None,
                    tokio::io::sink(),
                    timeout,
                    cancel_rx,
                )
                .await
            {
                Ok(FileOpResponse::Preview(p)) => {
                    emit_preview_result(as_json, target.mode(), target.machine(), &p)
                }
                Ok(FileOpResponse::Replace(r)) => {
                    emit_replace_result(as_json, target.mode(), target.machine(), &r)
                }
                Ok(other) => emit_file_error(
                    as_json,
                    &FileWorkflowError::Transport(TransportError::ProtocolError {
                        message: format!("unexpected FileOpResponse for replace: {other:?}"),
                    }),
                ),
                Err(err) => emit_file_error(as_json, &err),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_stage_attachment(
    socket_override: Option<&Path>,
    autostart: bool,
    local_file: PathBuf,
    machine: Option<String>,
    transport_cmd: Vec<String>,
    session: Option<String>,
    paste: bool,
    max_bytes: u64,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    if paste && session.is_none() {
        return emit_file_error(
            as_json,
            &FileWorkflowError::InvalidInput {
                reason: "--paste requires --session <target>".to_owned(),
            },
        );
    }
    if max_bytes == 0 {
        return emit_file_error(
            as_json,
            &FileWorkflowError::InvalidInput {
                reason: "--max-bytes must be greater than 0".to_owned(),
            },
        );
    }

    let raw_filename = match local_file.file_name().and_then(|n| n.to_str()) {
        Some(name) => name.to_owned(),
        None => {
            return emit_file_error(
                as_json,
                &FileWorkflowError::AmbiguousPath {
                    path: local_file.display().to_string(),
                    reason: "local attachment path does not have a valid filename".to_owned(),
                },
            );
        }
    };
    let sanitized = match sanitize_attachment_filename(&raw_filename) {
        Ok(s) => s,
        Err(err) => return emit_file_error(as_json, &err),
    };

    // Fast-fail client-side size check BEFORE spawning transport (zero remote temp files!).
    let (upload_sha, upload_size) = match hash_file_sha256(&local_file) {
        Ok(pair) => pair,
        Err(err) => return emit_file_error(as_json, &err),
    };
    if upload_size > max_bytes {
        return emit_file_error(
            as_json,
            &FileWorkflowError::AttachmentTooLarge {
                size: upload_size,
                max_bytes,
            },
        );
    }

    let target = match resolve_file_target(socket_override, machine, transport_cmd) {
        Ok(t) => t,
        Err(err) => return emit_file_error(as_json, &err),
    };

    let staged = match &target {
        FileTarget::Local => {
            let file = match fs::File::open(&local_file) {
                Ok(f) => f,
                Err(err) => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Io {
                            path: Some(local_file.display().to_string()),
                            message: err.to_string(),
                        },
                    );
                }
            };
            match local_stage_attachment_from_reader(&sanitized, file, max_bytes, None) {
                Ok(s) => s,
                Err(err) => return emit_file_error(as_json, &err),
            }
        }
        FileTarget::Transport { argv, .. } => {
            let file = match tokio::fs::File::open(&local_file).await {
                Ok(f) => f,
                Err(err) => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Io {
                            path: Some(local_file.display().to_string()),
                            message: err.to_string(),
                        },
                    );
                }
            };
            let timeout = timeout_ms.map(Duration::from_millis);
            let handshake_timeout = timeout
                .map(|t| t.min(DEFAULT_HANDSHAKE_TIMEOUT))
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            let client = match StdioTransportClient::spawn(argv, handshake_timeout).await {
                Ok(c) => c,
                Err(err) => return emit_file_error(as_json, &FileWorkflowError::Transport(err)),
            };
            let cancel_rx = spawn_signal_cancel_channel();
            let req = FileOpRequest::StageAttachment {
                filename: sanitized,
                max_bytes,
                upload_size: Some(upload_size),
                upload_sha256: Some(upload_sha),
                staging_dir_override: None,
            };
            match client
                .file_op(req, Some(file), tokio::io::sink(), timeout, cancel_rx)
                .await
            {
                Ok(FileOpResponse::StageAttachment(s)) => s,
                Ok(other) => {
                    return emit_file_error(
                        as_json,
                        &FileWorkflowError::Transport(TransportError::ProtocolError {
                            message: format!(
                                "unexpected FileOpResponse for stage-attachment: {other:?}"
                            ),
                        }),
                    );
                }
                Err(err) => return emit_file_error(as_json, &err),
            }
        }
    };

    // Optional `--paste --session <target>` delivery via `session.deliver` (no_enter = true).
    let mut pasted = false;
    let mut delivery_status: Option<String> = None;
    let mut delivery_target: Option<String> = None;

    if paste {
        let raw_session = session.expect("validated above");
        let routed_target = if raw_session.contains(':') {
            raw_session
        } else if let Some(m) = target.machine() {
            format!("{m}:{raw_session}")
        } else {
            raw_session
        };
        delivery_target = Some(routed_target.clone());

        match deliver_staged_path(
            socket_override,
            autostart,
            &routed_target,
            &staged.shell_escaped_path,
        )
        .await
        {
            Ok(status) => {
                pasted = true;
                delivery_status = Some(status);
            }
            Err(err) => return emit_file_error(as_json, &err),
        }
    }

    emit_stage_attachment_result(
        as_json,
        target.mode(),
        target.machine(),
        &staged,
        pasted,
        delivery_target.as_deref(),
        delivery_status.as_deref(),
    )
}

async fn deliver_staged_path(
    socket_override: Option<&Path>,
    autostart: bool,
    routed_target: &str,
    shell_escaped_path: &str,
) -> Result<String, FileWorkflowError> {
    let local_paths =
        RuntimePaths::resolve(socket_override).map_err(|err| FileWorkflowError::Io {
            path: None,
            message: err.to_string(),
        })?;
    let resolved = resolve_socket_for_target(&local_paths, routed_target).map_err(|err| {
        FileWorkflowError::InvalidInput {
            reason: err.to_string(),
        }
    })?;
    let exe_path = std::env::current_exe().map_err(|err| FileWorkflowError::Io {
        path: None,
        message: format!("failed to locate current `wells` executable: {err}"),
    })?;

    if resolved.is_remote {
        if let Some(ref machine_config) = resolved.machine_config {
            let timeout = tunnel_connect_timeout_from_env(DEFAULT_TUNNEL_ENSURE_TIMEOUT);
            ensure_machine_tunnel(&exe_path, &local_paths, machine_config, timeout)
                .await
                .map_err(|err| FileWorkflowError::Io {
                    path: None,
                    message: err.to_string(),
                })?;
        }
    } else {
        ensure_running(&exe_path, &local_paths, socket_override, autostart)
            .await
            .map_err(|err| FileWorkflowError::Io {
                path: None,
                message: err.to_string(),
            })?;
    }

    let mut client = DaemonClient::connect(&resolved.paths.socket_path)
        .await
        .map_err(|err| FileWorkflowError::Io {
            path: None,
            message: err.to_string(),
        })?;

    let result = client
        .session_deliver(&SessionDeliverParams {
            target: resolved.session,
            text: shell_escaped_path.to_owned(),
            no_enter: true,
            idempotency_key: None,
            timeout_ms: None,
            quiet_ms: None,
            allow_while_blocked: false,
            envelope: None,
        })
        .await
        .map_err(|err| FileWorkflowError::Io {
            path: None,
            message: err.to_string(),
        })?;

    Ok(result.status.to_string())
}

// ---------------------------------------------------------------------------
// Output Formatting
// ---------------------------------------------------------------------------

fn emit_read_result(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    meta: &FileReadMeta,
    bytes: &[u8],
) -> ExitCode {
    if as_json {
        let (is_utf8, content, content_base64) = match std::str::from_utf8(bytes) {
            Ok(text) => (true, Some(text.to_owned()), None),
            Err(_) => (false, None, Some(encode_base64(bytes))),
        };
        let payload = json!({
            "ok": true,
            "mode": mode,
            "machine": machine,
            "path": meta.path,
            "sha256": meta.sha256,
            "size": meta.size,
            "mtime_ms": meta.mtime_ms,
            "offset": meta.offset,
            "bytes_read": meta.bytes_read,
            "truncated": meta.truncated,
            "is_utf8": is_utf8,
            "content": content,
            "content_base64": content_base64,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("file read JSON serialization")
        );
    } else {
        let mut stdout = io::stdout().lock();
        if let Err(err) = stdout.write_all(bytes).and_then(|()| stdout.flush()) {
            eprintln!("error: failed writing file output: {err}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn emit_preview_result(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    preview: &OverwritePreview,
) -> ExitCode {
    if as_json {
        let payload = json!({
            "ok": true,
            "preview": true,
            "mode": mode,
            "machine": machine,
            "path": preview.path,
            "target_exists": preview.target_exists,
            "current_sha256": preview.current_sha256,
            "current_size": preview.current_size,
            "new_sha256": preview.new_sha256,
            "new_size": preview.new_size,
            "bytes_delta": preview.bytes_delta,
            "unchanged": preview.unchanged,
            "is_binary": preview.is_binary,
            "replacements": preview.replacements,
            "diff": preview.diff,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("preview JSON serialization")
        );
    } else {
        let action = if !preview.target_exists {
            "create"
        } else if preview.unchanged {
            "unchanged"
        } else {
            "overwrite"
        };
        println!("Preview ({action}): {}", preview.path);
        if let Some(ref cur) = preview.current_sha256 {
            println!(
                "  current: sha256={cur} ({} bytes)",
                preview.current_size.unwrap_or(0)
            );
        }
        println!(
            "  new:     sha256={} ({} bytes, delta {:+} bytes)",
            preview.new_sha256, preview.new_size, preview.bytes_delta
        );
        if let Some(count) = preview.replacements {
            println!("  replacements: {count}");
        }
        if let Some(ref diff) = preview.diff
            && !diff.is_empty()
        {
            println!("{diff}");
        }
    }
    ExitCode::SUCCESS
}

fn emit_write_result(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    result: &FileWriteResult,
) -> ExitCode {
    if as_json {
        let payload = json!({
            "ok": true,
            "mode": mode,
            "machine": machine,
            "path": result.path,
            "created": result.created,
            "previous_sha256": result.previous_sha256,
            "sha256": result.sha256,
            "size": result.size,
            "mtime_ms": result.mtime_ms,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("write JSON serialization")
        );
    } else {
        let verb = if result.created { "Created" } else { "Updated" };
        println!(
            "{verb} {} ({} bytes, sha256={})",
            result.path, result.size, result.sha256
        );
    }
    ExitCode::SUCCESS
}

fn emit_replace_result(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    result: &FileReplaceResult,
) -> ExitCode {
    if as_json {
        let payload = json!({
            "ok": true,
            "mode": mode,
            "machine": machine,
            "path": result.path,
            "replacements": result.replacements,
            "previous_sha256": result.previous_sha256,
            "sha256": result.sha256,
            "previous_size": result.previous_size,
            "size": result.size,
            "mtime_ms": result.mtime_ms,
            "diff": result.diff,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("replace JSON serialization")
        );
    } else {
        println!(
            "Replaced {} occurrence(s) in {} ({} bytes, sha256={})",
            result.replacements, result.path, result.size, result.sha256
        );
    }
    ExitCode::SUCCESS
}

fn emit_stage_attachment_result(
    as_json: bool,
    mode: &str,
    machine: Option<&str>,
    staged: &StagedAttachment,
    pasted: bool,
    delivery_target: Option<&str>,
    delivery_status: Option<&str>,
) -> ExitCode {
    if as_json {
        let payload = json!({
            "ok": true,
            "mode": mode,
            "machine": machine,
            "path": staged.path,
            "shell_escaped_path": staged.shell_escaped_path,
            "filename": staged.filename,
            "size": staged.size,
            "sha256": staged.sha256,
            "staging_dir": staged.staging_dir,
            "pasted": pasted,
            "session": delivery_target,
            "delivery_status": delivery_status,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("stage-attachment JSON serialization")
        );
    } else {
        println!("{}", staged.shell_escaped_path);
        if pasted {
            eprintln!(
                "staged {} ({} bytes, sha256={}) and pasted to {} ({})",
                staged.path,
                staged.size,
                staged.sha256,
                delivery_target.unwrap_or("<session>"),
                delivery_status.unwrap_or("delivered")
            );
        }
    }
    ExitCode::SUCCESS
}

fn emit_file_error(as_json: bool, err: &FileWorkflowError) -> ExitCode {
    if as_json {
        let mut obj = serde_json::Map::new();
        obj.insert("ok".to_owned(), json!(false));
        obj.insert("error_kind".to_owned(), json!(err.kind_code()));
        obj.insert("error".to_owned(), json!(err.to_string()));
        match err {
            FileWorkflowError::SourceChanged {
                path,
                expected,
                actual,
            } => {
                obj.insert("path".to_owned(), json!(path));
                obj.insert("expected_sha256".to_owned(), json!(expected));
                obj.insert("actual_sha256".to_owned(), json!(actual));
            }
            FileWorkflowError::AmbiguousMatch { path, count } => {
                obj.insert("path".to_owned(), json!(path));
                obj.insert("match_count".to_owned(), json!(count));
            }
            FileWorkflowError::AttachmentTooLarge { size, max_bytes } => {
                obj.insert("size".to_owned(), json!(size));
                obj.insert("max_bytes".to_owned(), json!(max_bytes));
            }
            FileWorkflowError::AmbiguousPath { path, reason } => {
                obj.insert("path".to_owned(), json!(path));
                obj.insert("reason".to_owned(), json!(reason));
            }
            FileWorkflowError::ChecksumMismatch { expected, actual } => {
                obj.insert("expected_sha256".to_owned(), json!(expected));
                obj.insert("actual_sha256".to_owned(), json!(actual));
            }
            _ => {}
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::Value::Object(obj))
                .expect("file error JSON serialization")
        );
    } else {
        eprintln!("error [{}]: {err}", err.kind_code());
    }
    ExitCode::from(err.cli_exit_code())
}

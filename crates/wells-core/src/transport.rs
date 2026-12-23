//! Trusted stdio transport protocol and non-interactive (no-PTY) command execution (F45, ADR-0025).
//!
//! Provides:
//! - Strict validation of user-configured trusted connection commands (`transport_command`),
//! - Length-prefixed binary multiplexing over raw `stdin`/`stdout` pipes (no PTY, arbitrary binary
//!   preservation including NUL and invalid UTF-8 bytes, bounded frame size, explicit magic header),
//! - Mandatory version compatibility handshake (`Hello` / `HelloAck`) before executing any command,
//! - Deadlock-free concurrent `stdin` / `stdout` / `stderr` streaming for multi-MB payloads,
//! - Process-group-isolated (`process_group(0)` + `killpg`) cancellation, timeout, and abrupt
//!   disconnect cleanup with zero orphan processes.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::files::{
    FileOpRequest, FileOpResponse, FileWorkflowError, check_remote_supports_file_ops,
    execute_client_file_op, serve_remote_file_op,
};
use crate::handshake::BINARY_VERSION;
use crate::machine::{MachineConfig, resolve_ssh_bin, validate_ssh_host};
use crate::machine_mgmt::parse_semver_triple;
use crate::recovery::{contains_shell_metachar, parse_command_tokens};
use crate::session::is_process_group_alive;

/// 4-byte wire magic prefix prepended to every transport frame (`"WLTR"`).
pub const TRANSPORT_MAGIC: [u8; 4] = *b"WLTR";

/// Fixed wire header size: 4-byte magic + 1-byte tag + 4-byte big-endian payload length.
pub const FRAME_HEADER_LEN: usize = 9;

/// Current stdio transport wire protocol version (semver; major mismatch is incompatible).
///
/// - `1.0.0`: F45 non-interactive `ExecStart` framing.
/// - `1.1.0`: F46 cross-machine file workflow frames (`FileOpStart` / `FileOpResult`).
pub const TRANSPORT_PROTOCOL_VERSION: &str = "1.1.0";

/// Maximum payload length accepted for a single transport frame (256 KiB).
pub const MAX_FRAME_PAYLOAD_BYTES: usize = 256 * 1024;

/// Default chunk size used when streaming `stdin`, `stdout`, and `stderr` frames (64 KiB).
pub const DEFAULT_STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum number of argv elements permitted in a trusted transport command.
pub const MAX_TRANSPORT_ARGV_LEN: usize = 256;

/// Maximum byte length of any single argument in a trusted transport command (32 KiB).
pub const MAX_TRANSPORT_ARG_BYTES: usize = 32 * 1024;

/// Default grace period between `SIGTERM` and `SIGKILL` when cancelling a child process group.
pub const DEFAULT_CANCEL_GRACE_MS: u64 = 500;

/// Default timeout waiting for the remote endpoint's `HelloAck` handshake frame.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum diagnostic stderr bytes buffered from a spawned transport helper process (64 KiB).
const MAX_TRANSPORT_STDERR_BYTES: usize = 64 * 1024;

/// Maximum time the client waits for `ExecExit` after sending `Cancel` before terminating the transport.
const CANCEL_ACK_WAIT_EXTRA: Duration = Duration::from_millis(600);

/// CLI exit code for invalid command / argument validation failures.
pub const EXIT_CODE_INVALID_COMMAND: u8 = 2;

/// CLI exit code returned when local and remote transport protocol versions are incompatible.
pub const EXIT_CODE_VERSION_MISMATCH: u8 = 70;

/// CLI exit code returned when the transport connection drops unexpectedly mid-session.
pub const EXIT_CODE_DISCONNECTED: u8 = 71;

/// CLI exit code returned when the remote endpoint sends malformed or non-protocol output.
pub const EXIT_CODE_PROTOCOL_ERROR: u8 = 72;

/// Standard POSIX exit code returned when `--timeout-ms` elapses.
pub const EXIT_CODE_TIMEOUT: u8 = 124;

/// Standard POSIX exit code returned when execution is cancelled via `SIGINT` / `SIGTERM`.
pub const EXIT_CODE_CANCELLED: u8 = 130;

/// Errors returned by the stdio transport protocol, trust validator, and non-interactive executor.
#[derive(Debug, Error)]
pub enum TransportError {
    #[error("invalid transport or exec command: {reason}")]
    InvalidCommand { reason: String },

    #[error("transport version mismatch (local={local}, remote={remote}): {message}")]
    VersionMismatch {
        local: String,
        remote: String,
        message: String,
    },

    #[error("transport protocol error: {message}")]
    ProtocolError { message: String },

    #[error("transport frame payload too large ({len} bytes > max {max} bytes)")]
    FrameTooLarge { len: usize, max: usize },

    #[error("transport disconnected: {message}")]
    Disconnected { message: String },

    #[error("remote execution error [{code}]: {message}")]
    RemoteError { code: String, message: String },

    #[error("failed to spawn {program:?}: {reason}")]
    SpawnFailed { program: String, reason: String },

    #[error("transport handshake timed out after {timeout_ms}ms")]
    HandshakeTimeout { timeout_ms: u64 },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl TransportError {
    /// Machine-readable error classification string for `--json` CLI output.
    pub fn kind_code(&self) -> &'static str {
        match self {
            Self::InvalidCommand { .. } => "invalid_command",
            Self::VersionMismatch { .. } => "version_mismatch",
            Self::ProtocolError { .. } | Self::FrameTooLarge { .. } => "protocol_error",
            Self::Disconnected { .. } => "disconnected",
            Self::RemoteError { .. } => "remote_error",
            Self::SpawnFailed { .. } => "spawn_failed",
            Self::HandshakeTimeout { .. } => "handshake_timeout",
            Self::Io(_) => "io",
        }
    }

    /// Maps a [`TransportError`] to a distinct non-zero CLI exit code.
    pub fn cli_exit_code(&self) -> u8 {
        match self {
            Self::InvalidCommand { .. } => EXIT_CODE_INVALID_COMMAND,
            Self::VersionMismatch { .. } => EXIT_CODE_VERSION_MISMATCH,
            Self::Disconnected { .. } => EXIT_CODE_DISCONNECTED,
            Self::ProtocolError { .. } | Self::FrameTooLarge { .. } => EXIT_CODE_PROTOCOL_ERROR,
            Self::HandshakeTimeout { .. } => EXIT_CODE_TIMEOUT,
            Self::RemoteError { .. } | Self::SpawnFailed { .. } | Self::Io(_) => 1,
        }
    }
}

/// Wire frame tag identifying the frame variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameTag {
    Hello = 0x01,
    HelloAck = 0x02,
    ExecStart = 0x03,
    StdinChunk = 0x04,
    StdinEof = 0x05,
    StdoutChunk = 0x06,
    StderrChunk = 0x07,
    Cancel = 0x08,
    ExecExit = 0x09,
    Error = 0x0A,
    FileOpStart = 0x0B,
    FileOpResult = 0x0C,
}

impl FrameTag {
    /// Parses a raw wire tag byte into a [`FrameTag`].
    pub fn from_byte(byte: u8) -> Result<Self, TransportError> {
        match byte {
            0x01 => Ok(Self::Hello),
            0x02 => Ok(Self::HelloAck),
            0x03 => Ok(Self::ExecStart),
            0x04 => Ok(Self::StdinChunk),
            0x05 => Ok(Self::StdinEof),
            0x06 => Ok(Self::StdoutChunk),
            0x07 => Ok(Self::StderrChunk),
            0x08 => Ok(Self::Cancel),
            0x09 => Ok(Self::ExecExit),
            0x0A => Ok(Self::Error),
            0x0B => Ok(Self::FileOpStart),
            0x0C => Ok(Self::FileOpResult),
            other => Err(TransportError::ProtocolError {
                message: format!("unknown transport frame tag 0x{other:02x}"),
            }),
        }
    }
}

/// Client handshake payload sent immediately upon opening a stdio transport stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportHello {
    pub protocol_version: String,
    pub binary_version: String,
}

/// Server handshake acknowledgement payload returned in response to [`TransportHello`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportHelloAck {
    pub protocol_version: String,
    pub binary_version: String,
    pub compatible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Non-interactive command execution request sent over the stdio transport (or executed locally).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    /// Program (`argv[0]`) and arguments (`argv[1..]`). Executed directly with no shell and no PTY.
    pub argv: Vec<String>,
    /// Optional working directory for the child process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Additional environment variables merged into the child process environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// Optional payload for a `Cancel` frame specifying `SIGTERM` -> `SIGKILL` grace period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CancelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_ms: Option<u64>,
}

/// Final exit status reported by the remote server once stdout and stderr have drained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecExitStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    #[serde(default)]
    pub cancelled: bool,
}

/// Structured error frame reported by the remote transport endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportRemoteError {
    pub code: String,
    pub message: String,
}

/// Multiplexed transport frame sent over raw `stdin`/`stdout` pipes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Hello(TransportHello),
    HelloAck(TransportHelloAck),
    ExecStart(ExecRequest),
    StdinChunk(Vec<u8>),
    StdinEof,
    StdoutChunk(Vec<u8>),
    StderrChunk(Vec<u8>),
    Cancel(CancelRequest),
    ExecExit(ExecExitStatus),
    Error(TransportRemoteError),
    FileOpStart(FileOpRequest),
    FileOpResult(FileOpResponse),
}

impl Frame {
    /// Returns the wire [`FrameTag`] corresponding to this frame.
    pub fn tag(&self) -> FrameTag {
        match self {
            Self::Hello(_) => FrameTag::Hello,
            Self::HelloAck(_) => FrameTag::HelloAck,
            Self::ExecStart(_) => FrameTag::ExecStart,
            Self::StdinChunk(_) => FrameTag::StdinChunk,
            Self::StdinEof => FrameTag::StdinEof,
            Self::StdoutChunk(_) => FrameTag::StdoutChunk,
            Self::StderrChunk(_) => FrameTag::StderrChunk,
            Self::Cancel(_) => FrameTag::Cancel,
            Self::ExecExit(_) => FrameTag::ExecExit,
            Self::Error(_) => FrameTag::Error,
            Self::FileOpStart(_) => FrameTag::FileOpStart,
            Self::FileOpResult(_) => FrameTag::FileOpResult,
        }
    }
}

/// Result of comparing local and remote transport protocol versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportVersionCheck {
    /// Major versions match; transport session may proceed.
    Compatible,
    /// Protocol versions are invalid or differ in major version; refuse execution immediately.
    Incompatible {
        local: String,
        remote: String,
        reason: String,
    },
}

impl TransportVersionCheck {
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }
}

/// Pure semver compatibility check for the stdio transport protocol.
///
/// Requires both versions to parse as `major.minor.patch` and share the exact same `major` number.
pub fn check_transport_version_compatibility(local: &str, remote: &str) -> TransportVersionCheck {
    let Some(local_ver) = parse_semver_triple(local) else {
        return TransportVersionCheck::Incompatible {
            local: local.to_owned(),
            remote: remote.to_owned(),
            reason: format!("invalid local transport protocol version {local:?}"),
        };
    };
    let Some(remote_ver) = parse_semver_triple(remote) else {
        return TransportVersionCheck::Incompatible {
            local: local.to_owned(),
            remote: remote.to_owned(),
            reason: format!("invalid remote transport protocol version {remote:?}"),
        };
    };

    if local_ver.0 != remote_ver.0 {
        return TransportVersionCheck::Incompatible {
            local: local.to_owned(),
            remote: remote.to_owned(),
            reason: format!(
                "major protocol version mismatch: local v{} vs remote v{}",
                local_ver.0, remote_ver.0
            ),
        };
    }

    TransportVersionCheck::Compatible
}

/// Outcome of a local or remote non-interactive command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutcome {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
}

impl ExecOutcome {
    /// Returns `true` when the command exited cleanly with status `0` and was neither cancelled nor timed out.
    pub fn success(&self) -> bool {
        !self.cancelled && !self.timed_out && self.exit_code == Some(0)
    }

    /// Maps the execution outcome to a POSIX-compatible CLI exit code (`0..=255`).
    pub fn cli_exit_code(&self) -> u8 {
        if self.timed_out {
            return EXIT_CODE_TIMEOUT;
        }
        if self.cancelled {
            return EXIT_CODE_CANCELLED;
        }
        if let Some(code) = self.exit_code {
            return (code & 0xff) as u8;
        }
        if let Some(sig) = self.signal {
            let clamped = sig.clamp(1, 127) as u8;
            return 128u8.saturating_add(clamped);
        }
        1
    }
}

// ---------------------------------------------------------------------------
// Trusted Connection Command Validation & Builders
// ---------------------------------------------------------------------------

/// Strictly validates a user-configured trusted transport connection command (`argv`).
///
/// Guarantees:
/// - Non-empty `argv` within [`MAX_TRANSPORT_ARGV_LEN`],
/// - Non-empty `argv[0]` without leading `-`, control characters, CR/LF, or NUL bytes,
/// - No argument contains NUL bytes or exceeds [`MAX_TRANSPORT_ARG_BYTES`],
/// - Never invokes a shell; callers spawn `argv[0]` directly with `argv[1..]`.
pub fn validate_transport_command(argv: &[String]) -> Result<Vec<String>, TransportError> {
    if argv.is_empty() {
        return Err(TransportError::InvalidCommand {
            reason: "transport command must not be empty".to_owned(),
        });
    }
    if argv.len() > MAX_TRANSPORT_ARGV_LEN {
        return Err(TransportError::InvalidCommand {
            reason: format!(
                "transport command has too many arguments ({} > max {MAX_TRANSPORT_ARGV_LEN})",
                argv.len()
            ),
        });
    }

    let program = argv[0].trim();
    if program.is_empty() {
        return Err(TransportError::InvalidCommand {
            reason: "transport command executable (argv[0]) must not be empty".to_owned(),
        });
    }
    if program != argv[0] {
        return Err(TransportError::InvalidCommand {
            reason: "transport command executable (argv[0]) must not have leading or trailing whitespace".to_owned(),
        });
    }
    if program.starts_with('-') {
        return Err(TransportError::InvalidCommand {
            reason: format!("transport command executable {program:?} must not start with '-'"),
        });
    }
    if program.chars().any(|c| c.is_control() || c == '\0') {
        return Err(TransportError::InvalidCommand {
            reason:
                "transport command executable (argv[0]) must not contain control or NUL characters"
                    .to_owned(),
        });
    }

    for (idx, arg) in argv.iter().enumerate() {
        if arg.len() > MAX_TRANSPORT_ARG_BYTES {
            return Err(TransportError::InvalidCommand {
                reason: format!(
                    "transport command argument #{idx} exceeds max size ({} > {MAX_TRANSPORT_ARG_BYTES} bytes)",
                    arg.len()
                ),
            });
        }
        if arg.bytes().any(|b| b == 0) {
            return Err(TransportError::InvalidCommand {
                reason: format!("transport command argument #{idx} must not contain NUL bytes"),
            });
        }
    }

    Ok(argv.to_vec())
}

/// Parses CLI `--transport-cmd` argument(s) into a validated explicit `argv` vector.
///
/// - Multiple repeated values (`--transport-cmd docker --transport-cmd exec ...`) are validated
///   verbatim as an explicit `argv` vector without shell parsing.
/// - A single value containing whitespace (when not pointing to an existing file on disk) is
///   rejected if it contains shell metacharacters (`;`, `|`, `&`, `$`, `` ` ``, `(`, `)`, `>`, `<`)
///   and then split via [`parse_command_tokens`].
pub fn parse_transport_command_args(raw_args: &[String]) -> Result<Vec<String>, TransportError> {
    if raw_args.is_empty() {
        return Err(TransportError::InvalidCommand {
            reason: "transport command must not be empty".to_owned(),
        });
    }

    if raw_args.len() == 1 {
        let single = &raw_args[0];
        if single.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
            return Err(TransportError::InvalidCommand {
                reason: "transport command must not contain NUL or newline characters".to_owned(),
            });
        }
        if Path::new(single).is_file() {
            return validate_transport_command(raw_args);
        }
        if contains_shell_metachar(single) {
            return Err(TransportError::InvalidCommand {
                reason: "single-string --transport-cmd must not contain shell metacharacters (; | & $ ` ( ) > <); pass explicit repeated --transport-cmd arguments instead".to_owned(),
            });
        }
        if single.chars().any(|c| c.is_ascii_whitespace()) {
            let tokens = parse_command_tokens(single)
                .map_err(|reason| TransportError::InvalidCommand { reason })?;
            return validate_transport_command(&tokens);
        }
    }

    validate_transport_command(raw_args)
}

/// Validates the target command `argv` to execute non-interactively (locally or remotely).
pub fn validate_exec_argv(argv: &[String]) -> Result<(), TransportError> {
    if argv.is_empty() {
        return Err(TransportError::InvalidCommand {
            reason: "command to execute must not be empty".to_owned(),
        });
    }
    if argv[0].trim().is_empty() {
        return Err(TransportError::InvalidCommand {
            reason: "command executable (argv[0]) must not be empty".to_owned(),
        });
    }
    if argv[0].chars().any(|c| c.is_control() || c == '\0') {
        return Err(TransportError::InvalidCommand {
            reason: "command executable must not contain control or NUL characters".to_owned(),
        });
    }
    for (idx, arg) in argv.iter().enumerate() {
        if arg.bytes().any(|b| b == 0) {
            return Err(TransportError::InvalidCommand {
                reason: format!("command argument #{idx} must not contain NUL bytes"),
            });
        }
    }
    Ok(())
}

/// Builds the trusted stdio transport command for a registered [`MachineConfig`].
///
/// - If `config.transport_command` is configured, validates and returns it verbatim.
/// - Otherwise derives a safe non-PTY OpenSSH invocation:
///   `ssh -T -o ConnectTimeout=... -o ServerAliveInterval=10 -o ServerAliveCountMax=2 -o BatchMode=yes -o StrictHostKeyChecking=yes [-p port] [extra_ssh_args...] -- <host> wells transport stdio`.
pub fn build_machine_transport_command(
    config: &MachineConfig,
    connect_timeout_secs: u64,
) -> Result<Vec<String>, TransportError> {
    if let Some(ref custom) = config.transport_command {
        return validate_transport_command(custom);
    }

    let host = validate_ssh_host(&config.host).map_err(|err| TransportError::InvalidCommand {
        reason: err.to_string(),
    })?;
    let program = resolve_ssh_bin(config);
    let timeout_secs = connect_timeout_secs.max(1);

    let mut argv = vec![
        program,
        "-T".to_owned(),
        "-o".to_owned(),
        format!("ConnectTimeout={timeout_secs}"),
        "-o".to_owned(),
        "ServerAliveInterval=10".to_owned(),
        "-o".to_owned(),
        "ServerAliveCountMax=2".to_owned(),
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
    ];

    if let Some(port) = config.port {
        argv.push("-p".to_owned());
        argv.push(port.to_string());
    }

    for extra in &config.extra_ssh_args {
        argv.push(extra.clone());
    }

    argv.push("--".to_owned());
    argv.push(host);
    argv.push(config.remote_wells_program().to_owned());
    argv.push("transport".to_owned());
    argv.push("stdio".to_owned());

    validate_transport_command(&argv)
}

// ---------------------------------------------------------------------------
// Wire Frame Codec
// ---------------------------------------------------------------------------

/// Encodes a [`Frame`] into wire bytes `[WLTR][tag:u8][len:u32be][payload]`.
pub fn encode_frame(frame: &Frame) -> Result<Vec<u8>, TransportError> {
    let tag = frame.tag() as u8;
    let payload: Vec<u8> = match frame {
        Frame::Hello(h) => serde_json::to_vec(h).map_err(|e| TransportError::ProtocolError {
            message: format!("failed to serialize Hello frame: {e}"),
        })?,
        Frame::HelloAck(a) => serde_json::to_vec(a).map_err(|e| TransportError::ProtocolError {
            message: format!("failed to serialize HelloAck frame: {e}"),
        })?,
        Frame::ExecStart(req) => {
            serde_json::to_vec(req).map_err(|e| TransportError::ProtocolError {
                message: format!("failed to serialize ExecStart frame: {e}"),
            })?
        }
        Frame::StdinChunk(bytes) | Frame::StdoutChunk(bytes) | Frame::StderrChunk(bytes) => {
            bytes.clone()
        }
        Frame::StdinEof => Vec::new(),
        Frame::Cancel(cancel) => {
            if cancel.grace_ms.is_none() {
                Vec::new()
            } else {
                serde_json::to_vec(cancel).map_err(|e| TransportError::ProtocolError {
                    message: format!("failed to serialize Cancel frame: {e}"),
                })?
            }
        }
        Frame::ExecExit(status) => {
            serde_json::to_vec(status).map_err(|e| TransportError::ProtocolError {
                message: format!("failed to serialize ExecExit frame: {e}"),
            })?
        }
        Frame::Error(err) => {
            serde_json::to_vec(err).map_err(|e| TransportError::ProtocolError {
                message: format!("failed to serialize Error frame: {e}"),
            })?
        }
        Frame::FileOpStart(req) => {
            serde_json::to_vec(req).map_err(|e| TransportError::ProtocolError {
                message: format!("failed to serialize FileOpStart frame: {e}"),
            })?
        }
        Frame::FileOpResult(resp) => {
            serde_json::to_vec(resp).map_err(|e| TransportError::ProtocolError {
                message: format!("failed to serialize FileOpResult frame: {e}"),
            })?
        }
    };

    if payload.len() > MAX_FRAME_PAYLOAD_BYTES {
        return Err(TransportError::FrameTooLarge {
            len: payload.len(),
            max: MAX_FRAME_PAYLOAD_BYTES,
        });
    }

    let len_u32 = u32::try_from(payload.len()).map_err(|_| TransportError::FrameTooLarge {
        len: payload.len(),
        max: MAX_FRAME_PAYLOAD_BYTES,
    })?;

    let mut wire = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    wire.extend_from_slice(&TRANSPORT_MAGIC);
    wire.push(tag);
    wire.extend_from_slice(&len_u32.to_be_bytes());
    wire.extend_from_slice(&payload);
    Ok(wire)
}

fn decode_payload(tag: FrameTag, payload: Vec<u8>) -> Result<Frame, TransportError> {
    match tag {
        FrameTag::Hello => {
            let hello =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed Hello frame payload: {e}"),
                })?;
            Ok(Frame::Hello(hello))
        }
        FrameTag::HelloAck => {
            let ack =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed HelloAck frame payload: {e}"),
                })?;
            Ok(Frame::HelloAck(ack))
        }
        FrameTag::ExecStart => {
            let req =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed ExecStart frame payload: {e}"),
                })?;
            Ok(Frame::ExecStart(req))
        }
        FrameTag::StdinChunk => Ok(Frame::StdinChunk(payload)),
        FrameTag::StdinEof => {
            if !payload.is_empty() {
                return Err(TransportError::ProtocolError {
                    message: format!(
                        "StdinEof frame must have empty payload, got {} bytes",
                        payload.len()
                    ),
                });
            }
            Ok(Frame::StdinEof)
        }
        FrameTag::StdoutChunk => Ok(Frame::StdoutChunk(payload)),
        FrameTag::StderrChunk => Ok(Frame::StderrChunk(payload)),
        FrameTag::Cancel => {
            if payload.is_empty() {
                Ok(Frame::Cancel(CancelRequest::default()))
            } else {
                let req = serde_json::from_slice(&payload).map_err(|e| {
                    TransportError::ProtocolError {
                        message: format!("malformed Cancel frame payload: {e}"),
                    }
                })?;
                Ok(Frame::Cancel(req))
            }
        }
        FrameTag::ExecExit => {
            let status =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed ExecExit frame payload: {e}"),
                })?;
            Ok(Frame::ExecExit(status))
        }
        FrameTag::Error => {
            let err =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed Error frame payload: {e}"),
                })?;
            Ok(Frame::Error(err))
        }
        FrameTag::FileOpStart => {
            let req =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed FileOpStart frame payload: {e}"),
                })?;
            Ok(Frame::FileOpStart(req))
        }
        FrameTag::FileOpResult => {
            let resp =
                serde_json::from_slice(&payload).map_err(|e| TransportError::ProtocolError {
                    message: format!("malformed FileOpResult frame payload: {e}"),
                })?;
            Ok(Frame::FileOpResult(resp))
        }
    }
}

fn format_unexpected_magic_snippet(bytes: &[u8]) -> String {
    let preview_len = bytes.len().min(96);
    let snippet = String::from_utf8_lossy(&bytes[..preview_len]);
    let single_line: String = snippet
        .chars()
        .map(|c| match c {
            '\r' | '\n' => ' ',
            c if c.is_control() => '?',
            c => c,
        })
        .collect();
    single_line.trim().to_owned()
}

/// Decodes a single [`Frame`] from an in-memory byte slice, returning `(frame, bytes_consumed)`.
pub fn decode_frame_from_slice(buf: &[u8]) -> Result<(Frame, usize), TransportError> {
    if buf.is_empty() {
        return Err(TransportError::Disconnected {
            message: "empty buffer while decoding transport frame".to_owned(),
        });
    }

    let magic_check_len = buf.len().min(TRANSPORT_MAGIC.len());
    if buf[..magic_check_len] != TRANSPORT_MAGIC[..magic_check_len] {
        return Err(TransportError::ProtocolError {
            message: format!(
                "unexpected non-protocol bytes from peer (expected WLTR magic, got {:?})",
                format_unexpected_magic_snippet(buf)
            ),
        });
    }

    if buf.len() < FRAME_HEADER_LEN {
        return Err(TransportError::Disconnected {
            message: format!(
                "truncated transport frame header ({} < {FRAME_HEADER_LEN} bytes)",
                buf.len()
            ),
        });
    }

    let tag = FrameTag::from_byte(buf[4])?;
    let payload_len = u32::from_be_bytes([buf[5], buf[6], buf[7], buf[8]]) as usize;
    if payload_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(TransportError::FrameTooLarge {
            len: payload_len,
            max: MAX_FRAME_PAYLOAD_BYTES,
        });
    }

    let total_len = FRAME_HEADER_LEN + payload_len;
    if buf.len() < total_len {
        return Err(TransportError::Disconnected {
            message: format!(
                "truncated transport frame payload (have {} of {payload_len} bytes)",
                buf.len() - FRAME_HEADER_LEN
            ),
        });
    }

    let payload = buf[FRAME_HEADER_LEN..total_len].to_vec();
    let frame = decode_payload(tag, payload)?;
    Ok((frame, total_len))
}

/// Writes a single encoded [`Frame`] to `writer` (without forcing flush unless caller flushes).
pub async fn write_frame<W: AsyncWrite + Unpin + ?Sized>(
    writer: &mut W,
    frame: &Frame,
) -> Result<(), TransportError> {
    let encoded = encode_frame(frame)?;
    writer.write_all(&encoded).await.map_err(|err| {
        if matches!(
            err.kind(),
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof
        ) {
            TransportError::Disconnected {
                message: format!("transport write failed: {err}"),
            }
        } else {
            TransportError::Io(err)
        }
    })
}

/// Reads the next [`Frame`] from `reader`.
///
/// Returns `Ok(None)` only on clean EOF at a frame boundary (0 bytes read).
/// Detects non-protocol peer output (invalid magic), oversized frames before allocation,
/// unknown frame tags, and mid-frame EOF truncation.
pub async fn read_frame<R: AsyncRead + Unpin + ?Sized>(
    reader: &mut R,
) -> Result<Option<Frame>, TransportError> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    let mut filled = 0usize;

    while filled < FRAME_HEADER_LEN {
        let n = reader
            .read(&mut header[filled..])
            .await
            .map_err(|err| match err.kind() {
                ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => {
                    TransportError::Disconnected {
                        message: format!("transport read failed: {err}"),
                    }
                }
                _ => TransportError::Io(err),
            })?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            let magic_len = filled.min(TRANSPORT_MAGIC.len());
            if header[..magic_len] != TRANSPORT_MAGIC[..magic_len] {
                return Err(TransportError::ProtocolError {
                    message: format!(
                        "unexpected non-protocol output from remote peer: {:?}",
                        format_unexpected_magic_snippet(&header[..filled])
                    ),
                });
            }
            return Err(TransportError::Disconnected {
                message: format!(
                    "truncated transport frame header (got {filled} of {FRAME_HEADER_LEN} bytes before EOF)"
                ),
            });
        }
        filled += n;
        let magic_len = filled.min(TRANSPORT_MAGIC.len());
        if header[..magic_len] != TRANSPORT_MAGIC[..magic_len] {
            // Non-protocol banner/text detected immediately; grab a short diagnostic snippet
            // without risking an indefinite block.
            let mut preview = header[..filled].to_vec();
            let mut extra = [0u8; 128];
            if let Ok(Ok(extra_n)) =
                tokio::time::timeout(Duration::from_millis(25), reader.read(&mut extra)).await
                && extra_n > 0
            {
                preview.extend_from_slice(&extra[..extra_n]);
            }
            return Err(TransportError::ProtocolError {
                message: format!(
                    "unexpected non-protocol output from remote peer: {:?}",
                    format_unexpected_magic_snippet(&preview)
                ),
            });
        }
    }

    let tag = FrameTag::from_byte(header[4])?;
    let payload_len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if payload_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(TransportError::FrameTooLarge {
            len: payload_len,
            max: MAX_FRAME_PAYLOAD_BYTES,
        });
    }

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut payload).await.map_err(|err| {
            if matches!(
                err.kind(),
                ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
            ) {
                TransportError::Disconnected {
                    message: format!(
                        "truncated transport frame payload (expected {payload_len} bytes): {err}"
                    ),
                }
            } else {
                TransportError::Io(err)
            }
        })?;
    }

    let frame = decode_payload(tag, payload)?;
    Ok(Some(frame))
}

// ---------------------------------------------------------------------------
// Process-Group Cleanup Helper (Zero Orphans)
// ---------------------------------------------------------------------------

/// Terminates an entire isolated process group (`process_group(0)`) with `SIGTERM`, waits up to
/// `grace` for `child` to exit, escalates to `SIGKILL` on `-pid`, reaps `child`, and ensures no
/// orphaned descendants remain alive in the process group.
async fn terminate_and_reap_process_group(
    child: &mut Child,
    pid: Option<u32>,
    grace: Duration,
) -> Option<ExitStatus> {
    if let Some(pgid) = pid {
        // SAFETY: Child was spawned with `process_group(0)`, so `-pgid` targets only that
        // child and its descendants.
        let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGTERM) };
    } else {
        let _ = child.start_kill();
    }

    let status = match tokio::time::timeout(grace, child.wait()).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(_)) => None,
        Err(_) => {
            if let Some(pgid) = pid {
                let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };
            } else {
                let _ = child.kill().await;
            }
            tokio::time::timeout(Duration::from_millis(500), child.wait())
                .await
                .ok()
                .and_then(Result::ok)
        }
    };

    // Ensure no stubborn grandchildren outlive the reaped leader in the process group.
    if let Some(pgid) = pid
        && is_process_group_alive(pgid)
    {
        let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };
        let deadline = Instant::now() + Duration::from_millis(300);
        while is_process_group_alive(pgid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    status
}

fn exit_status_to_parts(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), status.signal())
}

// ---------------------------------------------------------------------------
// Local Non-Interactive (No-PTY) Execution
// ---------------------------------------------------------------------------

/// Executes `request` locally with NO PTY allocated, preserving exact binary `stdin`, `stdout`,
/// `stderr`, exit code, and signal inside an isolated process group (`process_group(0)`).
pub async fn exec_local_noninteractive<SIn, SOut, SErr>(
    request: &ExecRequest,
    stdin: Option<SIn>,
    mut stdout: SOut,
    mut stderr: SErr,
    timeout: Option<Duration>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<ExecOutcome, TransportError>
where
    SIn: AsyncRead + Unpin + Send + 'static,
    SOut: AsyncWrite + Unpin + Send + 'static,
    SErr: AsyncWrite + Unpin + Send + 'static,
{
    validate_exec_argv(&request.argv)?;

    if *cancel_rx.borrow() {
        return Ok(ExecOutcome {
            exit_code: None,
            signal: None,
            cancelled: true,
            timed_out: false,
        });
    }

    let mut cmd = TokioCommand::new(&request.argv[0]);
    cmd.args(&request.argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(&request.env)
        .process_group(0);

    if let Some(ref cwd) = request.cwd {
        cmd.current_dir(cwd);
    }

    let mut child = cmd.spawn().map_err(|err| TransportError::SpawnFailed {
        program: request.argv[0].clone(),
        reason: err.to_string(),
    })?;
    let child_pid = child.id();

    let mut child_stdin = child.stdin.take();
    let mut child_stdout = child.stdout.take();
    let mut child_stderr = child.stderr.take();

    let stdin_task: Option<JoinHandle<()>> = if let Some(mut reader) = stdin {
        child_stdin.take().map(|mut sink| {
            tokio::spawn(async move {
                let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if sink.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = sink.shutdown().await;
            })
        })
    } else {
        // Close child stdin immediately so commands reading EOF do not hang.
        drop(child_stdin.take());
        None
    };

    let stdout_task = tokio::spawn(async move {
        let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
        if let Some(ref mut pipe) = child_stdout {
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if stdout.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        let _ = stdout.flush().await;
    });

    let stderr_task = tokio::spawn(async move {
        let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
        if let Some(ref mut pipe) = child_stderr {
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if stderr.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        let _ = stderr.flush().await;
    });

    let deadline_fut = async {
        match timeout {
            Some(dur) => tokio::time::sleep(dur).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(deadline_fut);

    let cancel_fut = async {
        loop {
            if *cancel_rx.borrow() {
                break;
            }
            if cancel_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::pin!(cancel_fut);

    let grace = Duration::from_millis(DEFAULT_CANCEL_GRACE_MS);

    let outcome = tokio::select! {
        status_res = child.wait() => {
            if let Some(handle) = stdin_task {
                handle.abort();
            }
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let status = status_res?;
            let (exit_code, signal) = exit_status_to_parts(status);
            ExecOutcome {
                exit_code,
                signal,
                cancelled: false,
                timed_out: false,
            }
        }
        _ = &mut deadline_fut => {
            if let Some(handle) = stdin_task {
                handle.abort();
            }
            let status = terminate_and_reap_process_group(&mut child, child_pid, grace).await;
            let _ = tokio::time::timeout(Duration::from_millis(300), stdout_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(300), stderr_task).await;
            let (exit_code, signal) = status.map_or((None, None), exit_status_to_parts);
            ExecOutcome {
                exit_code,
                signal,
                cancelled: false,
                timed_out: true,
            }
        }
        _ = &mut cancel_fut => {
            if let Some(handle) = stdin_task {
                handle.abort();
            }
            let status = terminate_and_reap_process_group(&mut child, child_pid, grace).await;
            let _ = tokio::time::timeout(Duration::from_millis(300), stdout_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(300), stderr_task).await;
            let (exit_code, signal) = status.map_or((None, None), exit_status_to_parts);
            ExecOutcome {
                exit_code,
                signal,
                cancelled: true,
                timed_out: false,
            }
        }
    };

    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Stdio Transport Server (`wells transport stdio`)
// ---------------------------------------------------------------------------

/// Runs the framed stdio transport server endpoint on `(reader, writer)` using the built-in
/// [`TRANSPORT_PROTOCOL_VERSION`] and [`BINARY_VERSION`].
pub async fn serve_stdio_transport<R, W>(reader: R, writer: W) -> Result<(), TransportError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_stdio_transport_with_version(reader, writer, TRANSPORT_PROTOCOL_VERSION, BINARY_VERSION)
        .await
}

/// Runs the framed stdio transport server endpoint announcing an explicit protocol/binary version.
///
/// Exposed primarily for deterministic version-compatibility unit and integration tests.
pub async fn serve_stdio_transport_with_version<R, W>(
    mut reader: R,
    mut writer: W,
    server_protocol_version: &str,
    server_binary_version: &str,
) -> Result<(), TransportError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // 1. Mandatory Version Handshake.
    let first = match read_frame(&mut reader).await? {
        Some(frame) => frame,
        None => {
            return Err(TransportError::Disconnected {
                message: "peer closed connection before Hello handshake".to_owned(),
            });
        }
    };

    let client_hello = match first {
        Frame::Hello(hello) => hello,
        other => {
            let err_frame = Frame::Error(TransportRemoteError {
                code: "expected_hello".to_owned(),
                message: format!("expected Hello frame, got {:?}", other.tag()),
            });
            let _ = write_frame(&mut writer, &err_frame).await;
            let _ = writer.flush().await;
            return Err(TransportError::ProtocolError {
                message: format!("expected Hello frame, got {:?}", other.tag()),
            });
        }
    };

    match check_transport_version_compatibility(
        server_protocol_version,
        &client_hello.protocol_version,
    ) {
        TransportVersionCheck::Compatible => {
            let ack = Frame::HelloAck(TransportHelloAck {
                protocol_version: server_protocol_version.to_owned(),
                binary_version: server_binary_version.to_owned(),
                compatible: true,
                message: None,
            });
            write_frame(&mut writer, &ack).await?;
            writer.flush().await?;
        }
        TransportVersionCheck::Incompatible {
            local,
            remote,
            reason,
        } => {
            let ack = Frame::HelloAck(TransportHelloAck {
                protocol_version: local.clone(),
                binary_version: server_binary_version.to_owned(),
                compatible: false,
                message: Some(reason.clone()),
            });
            let _ = write_frame(&mut writer, &ack).await;
            let _ = writer.flush().await;
            return Err(TransportError::VersionMismatch {
                local,
                remote,
                message: reason,
            });
        }
    }

    // 2. Receive ExecStart (or clean disconnect if peer only probed version).
    let second = match read_frame(&mut reader).await? {
        Some(frame) => frame,
        None => return Ok(()),
    };

    let request = match second {
        Frame::ExecStart(req) => req,
        Frame::FileOpStart(file_req) => {
            return serve_remote_file_op(file_req, reader, writer).await;
        }
        Frame::Cancel(_) => return Ok(()),
        other => {
            let err_frame = Frame::Error(TransportRemoteError {
                code: "expected_exec_start".to_owned(),
                message: format!("expected ExecStart frame, got {:?}", other.tag()),
            });
            let _ = write_frame(&mut writer, &err_frame).await;
            let _ = writer.flush().await;
            return Err(TransportError::ProtocolError {
                message: format!("expected ExecStart frame, got {:?}", other.tag()),
            });
        }
    };

    if let Err(err) = validate_exec_argv(&request.argv) {
        let err_frame = Frame::Error(TransportRemoteError {
            code: "invalid_command".to_owned(),
            message: err.to_string(),
        });
        let _ = write_frame(&mut writer, &err_frame).await;
        let _ = writer.flush().await;
        return Err(err);
    }

    // 3. Spawn child process with NO PTY inside its own isolated process group.
    let mut cmd = TokioCommand::new(&request.argv[0]);
    cmd.args(&request.argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(&request.env)
        .process_group(0);
    if let Some(ref cwd) = request.cwd {
        cmd.current_dir(cwd);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let err_frame = Frame::Error(TransportRemoteError {
                code: "spawn_failed".to_owned(),
                message: format!("failed to spawn {:?}: {err}", request.argv[0]),
            });
            let _ = write_frame(&mut writer, &err_frame).await;
            let _ = writer.flush().await;
            return Err(TransportError::SpawnFailed {
                program: request.argv[0].clone(),
                reason: err.to_string(),
            });
        }
    };

    let child_pid = child.id();
    let child_stdin = child.stdin.take();
    let mut child_stdout = child.stdout.take();
    let mut child_stderr = child.stderr.take();

    // 4. Outbound frame writer task (bounded channel for backpressure + batched flushes).
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(64);
    let (transport_broken_tx, mut transport_broken_rx) = watch::channel(false);

    let writer_task = tokio::spawn(async move {
        let mut res: Result<(), TransportError> = Ok(());
        while let Some(frame) = out_rx.recv().await {
            if let Err(err) = write_frame(&mut writer, &frame).await {
                let _ = transport_broken_tx.send(true);
                res = Err(err);
                break;
            }
            // Drain any immediately queued frames before flushing to keep multi-MB throughput high.
            while let Ok(next) = out_rx.try_recv() {
                if let Err(err) = write_frame(&mut writer, &next).await {
                    let _ = transport_broken_tx.send(true);
                    res = Err(err);
                    return res;
                }
            }
            if let Err(err) = writer.flush().await {
                let _ = transport_broken_tx.send(true);
                res = Err(TransportError::Disconnected {
                    message: format!("transport flush failed: {err}"),
                });
                break;
            }
        }
        let _ = writer.flush().await;
        res
    });

    // 5. Concurrent child stdout / stderr readers.
    let stdout_tx = out_tx.clone();
    let stdout_task = tokio::spawn(async move {
        let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
        if let Some(ref mut pipe) = child_stdout {
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if stdout_tx
                            .send(Frame::StdoutChunk(buf[..n].to_vec()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    });

    let stderr_tx = out_tx.clone();
    let stderr_task = tokio::spawn(async move {
        let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
        if let Some(ref mut pipe) = child_stderr {
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if stderr_tx
                            .send(Frame::StderrChunk(buf[..n].to_vec()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    });

    // 6. Decoupled child stdin writer task so transport reader can stay responsive.
    let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(32);
    let stdin_writer_task = tokio::spawn(async move {
        if let Some(mut sink) = child_stdin {
            while let Some(chunk) = stdin_rx.recv().await {
                if sink.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = sink.shutdown().await;
        }
    });

    // 7. Transport inbound reader task (forwards StdinChunk/StdinEof and signals Cancel / EOF).
    #[derive(Debug)]
    enum InboundControl {
        Cancel(Duration),
        PeerDisconnected,
    }
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<InboundControl>(4);
    let mut reader_broken_rx = transport_broken_rx.clone();

    let inbound_task = tokio::spawn(async move {
        let mut stdin_tx_opt = Some(stdin_tx);
        loop {
            let next_frame = tokio::select! {
                res = read_frame(&mut reader) => res,
                _ = async {
                    loop {
                        if *reader_broken_rx.borrow() {
                            break;
                        }
                        if reader_broken_rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                } => {
                    let _ = ctrl_tx.send(InboundControl::PeerDisconnected).await;
                    break;
                }
            };

            match next_frame {
                Ok(Some(Frame::StdinChunk(bytes))) => {
                    if let Some(ref tx) = stdin_tx_opt {
                        tokio::select! {
                            send_res = tx.send(bytes) => {
                                if send_res.is_err() {
                                    // Child closed its stdin; ignore further stdin chunks.
                                    stdin_tx_opt = None;
                                }
                            }
                            _ = async {
                                loop {
                                    if *reader_broken_rx.borrow() {
                                        break;
                                    }
                                    if reader_broken_rx.changed().await.is_err() {
                                        std::future::pending::<()>().await;
                                    }
                                }
                            } => {
                                let _ = ctrl_tx.send(InboundControl::PeerDisconnected).await;
                                break;
                            }
                        }
                    }
                }
                Ok(Some(Frame::StdinEof)) => {
                    stdin_tx_opt = None;
                }
                Ok(Some(Frame::Cancel(cancel))) => {
                    drop(stdin_tx_opt.take());
                    let grace =
                        Duration::from_millis(cancel.grace_ms.unwrap_or(DEFAULT_CANCEL_GRACE_MS));
                    let _ = ctrl_tx.send(InboundControl::Cancel(grace)).await;
                    break;
                }
                Ok(Some(_other)) => {
                    // Unexpected mid-exec control frame: treat as disconnect/cancel.
                    drop(stdin_tx_opt.take());
                    let _ = ctrl_tx.send(InboundControl::PeerDisconnected).await;
                    break;
                }
                Ok(None) | Err(_) => {
                    drop(stdin_tx_opt.take());
                    let _ = ctrl_tx.send(InboundControl::PeerDisconnected).await;
                    break;
                }
            }
        }
    });

    // 8. Coordinate child completion, cancel, or abrupt transport disconnect.
    let exit_frame_opt = tokio::select! {
        status_res = child.wait() => {
            // Child exited naturally: drain stdout & stderr completely BEFORE emitting ExecExit.
            inbound_task.abort();
            stdin_writer_task.abort();
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let status = status_res?;
            let (exit_code, signal) = exit_status_to_parts(status);
            Some(Frame::ExecExit(ExecExitStatus {
                exit_code,
                signal,
                cancelled: false,
            }))
        }
        ctrl = ctrl_rx.recv() => {
            inbound_task.abort();
            stdin_writer_task.abort();
            match ctrl {
                Some(InboundControl::Cancel(grace)) => {
                    let status = terminate_and_reap_process_group(&mut child, child_pid, grace).await;
                    let _ = tokio::time::timeout(Duration::from_millis(300), stdout_task).await;
                    let _ = tokio::time::timeout(Duration::from_millis(300), stderr_task).await;
                    let (exit_code, signal) = status.map_or((None, None), exit_status_to_parts);
                    Some(Frame::ExecExit(ExecExitStatus {
                        exit_code,
                        signal,
                        cancelled: true,
                    }))
                }
                Some(InboundControl::PeerDisconnected) | None => {
                    let grace = Duration::from_millis(DEFAULT_CANCEL_GRACE_MS);
                    let _ = terminate_and_reap_process_group(&mut child, child_pid, grace).await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), stdout_task).await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), stderr_task).await;
                    None
                }
            }
        }
        _ = async {
            loop {
                if *transport_broken_rx.borrow() {
                    break;
                }
                if transport_broken_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        } => {
            inbound_task.abort();
            stdin_writer_task.abort();
            let grace = Duration::from_millis(DEFAULT_CANCEL_GRACE_MS);
            let _ = terminate_and_reap_process_group(&mut child, child_pid, grace).await;
            let _ = tokio::time::timeout(Duration::from_millis(200), stdout_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(200), stderr_task).await;
            None
        }
    };

    if let Some(frame) = exit_frame_opt {
        let _ = out_tx.send(frame).await;
    }
    drop(out_tx);

    writer_task
        .await
        .map_err(|e| TransportError::Disconnected {
            message: format!("transport writer task panicked: {e}"),
        })?
}

// ---------------------------------------------------------------------------
// Stdio Transport Client
// ---------------------------------------------------------------------------

struct TransportChild {
    child: Child,
    pid: Option<u32>,
    stderr_task: Option<JoinHandle<Vec<u8>>>,
    reaped: bool,
}

impl TransportChild {
    async fn shutdown(&mut self, grace: Duration) -> String {
        if !self.reaped {
            // Give transport process a brief chance to exit cleanly after EOF before signalling.
            let exited = tokio::time::timeout(Duration::from_millis(250), self.child.wait())
                .await
                .is_ok();
            if !exited {
                let _ = terminate_and_reap_process_group(&mut self.child, self.pid, grace).await;
            } else if let Some(pgid) = self.pid
                && is_process_group_alive(pgid)
            {
                let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };
                let deadline = Instant::now() + Duration::from_millis(200);
                while is_process_group_alive(pgid) && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            self.reaped = true;
        }
        self.collect_stderr().await
    }

    async fn kill_now(&mut self, grace: Duration) -> String {
        if !self.reaped {
            let _ = terminate_and_reap_process_group(&mut self.child, self.pid, grace).await;
            self.reaped = true;
        }
        self.collect_stderr().await
    }

    async fn collect_stderr(&mut self) -> String {
        let Some(task) = self.stderr_task.take() else {
            return String::new();
        };
        let bytes = tokio::time::timeout(Duration::from_millis(300), task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}

impl Drop for TransportChild {
    fn drop(&mut self) {
        if !self.reaped
            && let Some(pgid) = self.pid
        {
            // Best-effort process-group cleanup if caller dropped without calling exec/close.
            let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };
        }
    }
}

/// Client speaking the framed stdio transport protocol over a spawned trusted connection command
/// or arbitrary async streams.
pub struct StdioTransportClient {
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    child: Option<TransportChild>,
    remote_hello: TransportHelloAck,
}

impl StdioTransportClient {
    /// Spawns a validated trusted connection command (`argv`) in its own process group and performs
    /// the mandatory version handshake.
    pub async fn spawn(
        argv: &[String],
        handshake_timeout: Duration,
    ) -> Result<Self, TransportError> {
        let validated = validate_transport_command(argv)?;

        let mut cmd = TokioCommand::new(&validated[0]);
        cmd.args(&validated[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);

        let mut child = cmd.spawn().map_err(|err| TransportError::SpawnFailed {
            program: validated[0].clone(),
            reason: err.to_string(),
        })?;
        let pid = child.id();

        let child_stdin = child.stdin.take().ok_or_else(|| {
            TransportError::Io(std::io::Error::other(
                "transport child stdin pipe unavailable",
            ))
        })?;
        let child_stdout = child.stdout.take().ok_or_else(|| {
            TransportError::Io(std::io::Error::other(
                "transport child stdout pipe unavailable",
            ))
        })?;
        let mut child_stderr = child.stderr.take();

        // Drain transport stderr continuously into a bounded ring so the helper never deadlocks.
        let stderr_task = tokio::spawn(async move {
            let mut captured = Vec::new();
            if let Some(ref mut err_pipe) = child_stderr {
                let mut buf = [0u8; 4096];
                loop {
                    match err_pipe.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if captured.len() < MAX_TRANSPORT_STDERR_BYTES {
                                let room = MAX_TRANSPORT_STDERR_BYTES - captured.len();
                                captured.extend_from_slice(&buf[..n.min(room)]);
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
            captured
        });

        let mut transport_child = TransportChild {
            child,
            pid,
            stderr_task: Some(stderr_task),
            reaped: false,
        };

        let mut reader: Box<dyn AsyncRead + Unpin + Send> = Box::new(child_stdout);
        let mut writer: Box<dyn AsyncWrite + Unpin + Send> = Box::new(child_stdin);

        match perform_client_handshake(
            &mut reader,
            &mut writer,
            TRANSPORT_PROTOCOL_VERSION,
            BINARY_VERSION,
            handshake_timeout,
        )
        .await
        {
            Ok(remote_hello) => Ok(Self {
                reader,
                writer,
                child: Some(transport_child),
                remote_hello,
            }),
            Err(err) => {
                drop(writer);
                drop(reader);
                let diag = transport_child
                    .kill_now(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await;
                Err(append_transport_diag(err, &diag))
            }
        }
    }

    /// Connects over existing async streams (useful for hermetic unit tests via `tokio::io::duplex`).
    pub async fn connect_streams<R, W>(
        reader: R,
        writer: W,
        handshake_timeout: Duration,
    ) -> Result<Self, TransportError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_streams_with_version(
            reader,
            writer,
            TRANSPORT_PROTOCOL_VERSION,
            BINARY_VERSION,
            handshake_timeout,
        )
        .await
    }

    /// Connects over existing async streams using an explicit client protocol/binary version.
    pub async fn connect_streams_with_version<R, W>(
        reader: R,
        writer: W,
        client_protocol_version: &str,
        client_binary_version: &str,
        handshake_timeout: Duration,
    ) -> Result<Self, TransportError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let mut boxed_reader: Box<dyn AsyncRead + Unpin + Send> = Box::new(reader);
        let mut boxed_writer: Box<dyn AsyncWrite + Unpin + Send> = Box::new(writer);

        let remote_hello = perform_client_handshake(
            &mut boxed_reader,
            &mut boxed_writer,
            client_protocol_version,
            client_binary_version,
            handshake_timeout,
        )
        .await?;

        Ok(Self {
            reader: boxed_reader,
            writer: boxed_writer,
            child: None,
            remote_hello,
        })
    }

    /// Returns the validated [`TransportHelloAck`] received from the remote endpoint.
    pub fn remote_hello(&self) -> &TransportHelloAck {
        &self.remote_hello
    }

    /// Executes `request` over this transport connection, concurrently streaming `stdin`, `stdout`,
    /// and `stderr` with cancellation, timeout, and abrupt disconnect handling.
    pub async fn exec<SIn, SOut, SErr>(
        mut self,
        request: ExecRequest,
        stdin: Option<SIn>,
        mut stdout: SOut,
        mut stderr: SErr,
        timeout: Option<Duration>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<ExecOutcome, TransportError>
    where
        SIn: AsyncRead + Unpin + Send + 'static,
        SOut: AsyncWrite + Unpin,
        SErr: AsyncWrite + Unpin,
    {
        validate_exec_argv(&request.argv)?;

        if *cancel_rx.borrow() {
            let _ = self.close_transport(false).await;
            return Ok(ExecOutcome {
                exit_code: None,
                signal: None,
                cancelled: true,
                timed_out: false,
            });
        }

        // Send ExecStart before spawning concurrent writer/reader loops.
        if let Err(err) = write_frame(&mut self.writer, &Frame::ExecStart(request)).await {
            let diag = self.close_transport(true).await;
            return Err(append_transport_diag(err, &diag));
        }
        if let Err(err) = self.writer.flush().await {
            let diag = self.close_transport(true).await;
            return Err(append_transport_diag(
                TransportError::Disconnected {
                    message: format!("failed to flush ExecStart: {err}"),
                },
                &diag,
            ));
        }

        let mut transport_reader = self.reader;
        let mut transport_writer = self.writer;
        let mut child_opt = self.child.take();

        // Outbound writer task handles StdinChunk, StdinEof, and Cancel without blocking reader.
        let (tx, mut rx) = mpsc::channel::<Frame>(32);
        let writer_task = tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                if write_frame(&mut transport_writer, &frame).await.is_err() {
                    break;
                }
                while let Ok(next) = rx.try_recv() {
                    if write_frame(&mut transport_writer, &next).await.is_err() {
                        return;
                    }
                }
                if transport_writer.flush().await.is_err() {
                    break;
                }
            }
            let _ = transport_writer.flush().await;
            let _ = transport_writer.shutdown().await;
        });

        // Concurrent local stdin reader task.
        let stdin_tx = tx.clone();
        let stdin_task = tokio::spawn(async move {
            if let Some(mut reader) = stdin {
                let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if stdin_tx
                                .send(Frame::StdinChunk(buf[..n].to_vec()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
            let _ = stdin_tx.send(Frame::StdinEof).await;
        });

        let deadline_fut = async {
            match timeout {
                Some(dur) => tokio::time::sleep(dur).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(deadline_fut);

        let cancel_fut = async {
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::pin!(cancel_fut);

        let grace_ms = DEFAULT_CANCEL_GRACE_MS;
        let mut result: Result<ExecOutcome, TransportError>;
        let mut force_kill_transport = false;

        loop {
            tokio::select! {
                frame_res = read_frame(&mut transport_reader) => {
                    match frame_res {
                        Ok(Some(Frame::StdoutChunk(bytes))) => {
                            stdout.write_all(&bytes).await?;
                        }
                        Ok(Some(Frame::StderrChunk(bytes))) => {
                            stderr.write_all(&bytes).await?;
                        }
                        Ok(Some(Frame::ExecExit(status))) => {
                            result = Ok(ExecOutcome {
                                exit_code: status.exit_code,
                                signal: status.signal,
                                cancelled: status.cancelled,
                                timed_out: false,
                            });
                            break;
                        }
                        Ok(Some(Frame::Error(remote_err))) => {
                            result = Err(TransportError::RemoteError {
                                code: remote_err.code,
                                message: remote_err.message,
                            });
                            break;
                        }
                        Ok(Some(other)) => {
                            force_kill_transport = true;
                            result = Err(TransportError::ProtocolError {
                                message: format!("unexpected frame {:?} during exec", other.tag()),
                            });
                            break;
                        }
                        Ok(None) => {
                            force_kill_transport = true;
                            result = Err(TransportError::Disconnected {
                                message: "remote transport closed unexpectedly before ExecExit".to_owned(),
                            });
                            break;
                        }
                        Err(err) => {
                            force_kill_transport = true;
                            result = Err(err);
                            break;
                        }
                    }
                }
                _ = &mut deadline_fut => {
                    stdin_task.abort();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(200),
                        tx.send(Frame::Cancel(CancelRequest { grace_ms: Some(grace_ms) })),
                    )
                    .await;
                    let ack_wait = Duration::from_millis(grace_ms) + CANCEL_ACK_WAIT_EXTRA;
                    let ack_exit = drain_until_exit_or_timeout(
                        &mut transport_reader,
                        &mut stdout,
                        &mut stderr,
                        ack_wait,
                    )
                    .await;
                    force_kill_transport = ack_exit.is_none();
                    let (exit_code, signal) = ack_exit
                        .map_or((None, None), |s| (s.exit_code, s.signal));
                    result = Ok(ExecOutcome {
                        exit_code,
                        signal,
                        cancelled: false,
                        timed_out: true,
                    });
                    break;
                }
                _ = &mut cancel_fut => {
                    stdin_task.abort();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(200),
                        tx.send(Frame::Cancel(CancelRequest { grace_ms: Some(grace_ms) })),
                    )
                    .await;
                    let ack_wait = Duration::from_millis(grace_ms) + CANCEL_ACK_WAIT_EXTRA;
                    let ack_exit = drain_until_exit_or_timeout(
                        &mut transport_reader,
                        &mut stdout,
                        &mut stderr,
                        ack_wait,
                    )
                    .await;
                    force_kill_transport = ack_exit.is_none();
                    let (exit_code, signal) = ack_exit
                        .map_or((None, None), |s| (s.exit_code, s.signal));
                    result = Ok(ExecOutcome {
                        exit_code,
                        signal,
                        cancelled: true,
                        timed_out: false,
                    });
                    break;
                }
            }
        }

        stdin_task.abort();
        drop(tx);
        if force_kill_transport {
            writer_task.abort();
        } else {
            let _ = tokio::time::timeout(Duration::from_millis(250), writer_task).await;
        }
        drop(transport_reader);

        let _ = stdout.flush().await;
        let _ = stderr.flush().await;

        let diag = if let Some(ref mut child) = child_opt {
            if force_kill_transport {
                child
                    .kill_now(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            } else {
                child
                    .shutdown(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            }
        } else {
            String::new()
        };

        if let Err(err) = result {
            result = Err(append_transport_diag(err, &diag));
        }

        result
    }

    /// Executes a cross-machine file workflow operation (`FileOpRequest`) over this transport
    /// connection, streaming upload/download bytes directly with zero Base64 overhead.
    pub async fn file_op<SIn, SOut>(
        mut self,
        request: FileOpRequest,
        upload: Option<SIn>,
        download: SOut,
        timeout: Option<Duration>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<FileOpResponse, FileWorkflowError>
    where
        SIn: AsyncRead + Unpin + Send + 'static,
        SOut: AsyncWrite + Unpin,
    {
        if let Err(err) = check_remote_supports_file_ops(&self.remote_hello.protocol_version) {
            let _ = self.close_transport(false).await;
            return Err(err);
        }

        let reader = self.reader;
        let writer = self.writer;
        let mut child_opt = self.child.take();

        let res = execute_client_file_op(
            reader, writer, request, upload, download, timeout, cancel_rx,
        )
        .await;

        let force_kill = match &res {
            Ok((_, fk)) => *fk,
            Err(FileWorkflowError::TransferInterrupted { .. })
            | Err(FileWorkflowError::Transport(_)) => true,
            Err(_) => false,
        };

        let diag = if let Some(ref mut child) = child_opt {
            if force_kill {
                child
                    .kill_now(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            } else {
                child
                    .shutdown(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            }
        } else {
            String::new()
        };

        match res {
            Ok((resp, _)) => Ok(resp),
            Err(FileWorkflowError::Transport(err)) => Err(FileWorkflowError::Transport(
                append_transport_diag(err, &diag),
            )),
            Err(other) => Err(other),
        }
    }

    async fn close_transport(&mut self, force_kill: bool) -> String {
        if let Some(ref mut child) = self.child {
            if force_kill {
                child
                    .kill_now(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            } else {
                child
                    .shutdown(Duration::from_millis(DEFAULT_CANCEL_GRACE_MS))
                    .await
            }
        } else {
            String::new()
        }
    }
}

async fn drain_until_exit_or_timeout<SOut, SErr>(
    reader: &mut (dyn AsyncRead + Unpin + Send),
    stdout: &mut SOut,
    stderr: &mut SErr,
    wait: Duration,
) -> Option<ExecExitStatus>
where
    SOut: AsyncWrite + Unpin,
    SErr: AsyncWrite + Unpin,
{
    let deadline = tokio::time::sleep(wait);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => return None,
            frame_res = read_frame(reader) => {
                match frame_res {
                    Ok(Some(Frame::StdoutChunk(bytes))) => {
                        let _ = stdout.write_all(&bytes).await;
                    }
                    Ok(Some(Frame::StderrChunk(bytes))) => {
                        let _ = stderr.write_all(&bytes).await;
                    }
                    Ok(Some(Frame::ExecExit(status))) => return Some(status),
                    _ => return None,
                }
            }
        }
    }
}

async fn perform_client_handshake(
    reader: &mut (dyn AsyncRead + Unpin + Send),
    writer: &mut (dyn AsyncWrite + Unpin + Send),
    local_protocol_version: &str,
    local_binary_version: &str,
    handshake_timeout: Duration,
) -> Result<TransportHelloAck, TransportError> {
    let hello = Frame::Hello(TransportHello {
        protocol_version: local_protocol_version.to_owned(),
        binary_version: local_binary_version.to_owned(),
    });

    let handshake_fut = async {
        write_frame(writer, &hello).await?;
        writer
            .flush()
            .await
            .map_err(|err| TransportError::Disconnected {
                message: format!("failed to flush Hello handshake: {err}"),
            })?;

        let response = match read_frame(reader).await? {
            Some(frame) => frame,
            None => {
                return Err(TransportError::Disconnected {
                    message: "remote transport closed connection during version handshake"
                        .to_owned(),
                });
            }
        };

        match response {
            Frame::HelloAck(ack) => {
                if !ack.compatible {
                    return Err(TransportError::VersionMismatch {
                        local: local_protocol_version.to_owned(),
                        remote: ack.protocol_version.clone(),
                        message: ack.message.unwrap_or_else(|| {
                            "remote transport rejected protocol version".to_owned()
                        }),
                    });
                }
                match check_transport_version_compatibility(
                    local_protocol_version,
                    &ack.protocol_version,
                ) {
                    TransportVersionCheck::Compatible => Ok(ack),
                    TransportVersionCheck::Incompatible {
                        local,
                        remote,
                        reason,
                    } => Err(TransportError::VersionMismatch {
                        local,
                        remote,
                        message: reason,
                    }),
                }
            }
            Frame::Error(remote_err) => Err(TransportError::RemoteError {
                code: remote_err.code,
                message: remote_err.message,
            }),
            other => Err(TransportError::ProtocolError {
                message: format!(
                    "expected HelloAck frame during handshake, got {:?}",
                    other.tag()
                ),
            }),
        }
    };

    tokio::time::timeout(handshake_timeout, handshake_fut)
        .await
        .map_err(|_| TransportError::HandshakeTimeout {
            timeout_ms: handshake_timeout.as_millis() as u64,
        })?
}

fn append_transport_diag(err: TransportError, diag: &str) -> TransportError {
    if diag.is_empty() {
        return err;
    }
    match err {
        TransportError::Disconnected { message } => TransportError::Disconnected {
            message: format!("{message} (transport stderr: {diag})"),
        },
        TransportError::ProtocolError { message } => TransportError::ProtocolError {
            message: format!("{message} (transport stderr: {diag})"),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // -----------------------------------------------------------------------
    // Frame Codec Unit Tests
    // -----------------------------------------------------------------------

    #[test]
    fn frame_encode_decode_roundtrip_all_variants_and_binary_bytes() {
        let arbitrary_binary: Vec<u8> = vec![
            0x00, 0x01, 0x02, 0x7f, 0x80, 0xfe, 0xff, b'\r', b'\n', 0x00, 0xc3, 0x28, 0xf0, 0x28,
        ];
        let mut env = BTreeMap::new();
        env.insert("FOO".to_owned(), "bar".to_owned());

        let frames = vec![
            Frame::Hello(TransportHello {
                protocol_version: TRANSPORT_PROTOCOL_VERSION.to_owned(),
                binary_version: "0.1.0".to_owned(),
            }),
            Frame::HelloAck(TransportHelloAck {
                protocol_version: TRANSPORT_PROTOCOL_VERSION.to_owned(),
                binary_version: "0.1.0".to_owned(),
                compatible: true,
                message: None,
            }),
            Frame::ExecStart(ExecRequest {
                argv: vec!["/bin/cat".to_owned(), "-u".to_owned()],
                cwd: Some("/tmp".to_owned()),
                env,
            }),
            Frame::StdinChunk(arbitrary_binary.clone()),
            Frame::StdinEof,
            Frame::StdoutChunk(arbitrary_binary.clone()),
            Frame::StderrChunk(arbitrary_binary),
            Frame::Cancel(CancelRequest { grace_ms: None }),
            Frame::Cancel(CancelRequest {
                grace_ms: Some(250),
            }),
            Frame::ExecExit(ExecExitStatus {
                exit_code: Some(42),
                signal: None,
                cancelled: false,
            }),
            Frame::Error(TransportRemoteError {
                code: "spawn_failed".to_owned(),
                message: "not found".to_owned(),
            }),
        ];

        for frame in frames {
            let wire = encode_frame(&frame).expect("encode frame");
            assert_eq!(&wire[..4], &TRANSPORT_MAGIC);
            let (decoded, consumed) = decode_frame_from_slice(&wire).expect("decode frame");
            assert_eq!(consumed, wire.len());
            assert_eq!(decoded, frame);
        }
    }

    #[test]
    fn frame_rejects_oversized_payload_on_encode_and_decode() {
        let oversized = vec![0xAB; MAX_FRAME_PAYLOAD_BYTES + 1];
        let err = encode_frame(&Frame::StdoutChunk(oversized)).unwrap_err();
        assert!(matches!(
            err,
            TransportError::FrameTooLarge { len, max }
            if len == MAX_FRAME_PAYLOAD_BYTES + 1 && max == MAX_FRAME_PAYLOAD_BYTES
        ));
        assert_eq!(err.cli_exit_code(), EXIT_CODE_PROTOCOL_ERROR);

        // Craft raw header claiming MAX + 1 bytes without allocating payload.
        let mut fake_header = Vec::new();
        fake_header.extend_from_slice(&TRANSPORT_MAGIC);
        fake_header.push(FrameTag::StdoutChunk as u8);
        fake_header.extend_from_slice(&((MAX_FRAME_PAYLOAD_BYTES as u32) + 1).to_be_bytes());
        let dec_err = decode_frame_from_slice(&fake_header).unwrap_err();
        assert!(matches!(dec_err, TransportError::FrameTooLarge { .. }));
    }

    #[test]
    fn frame_rejects_unknown_tag_and_non_empty_stdin_eof() {
        let mut bad_tag = Vec::new();
        bad_tag.extend_from_slice(&TRANSPORT_MAGIC);
        bad_tag.push(0xFE);
        bad_tag.extend_from_slice(&0u32.to_be_bytes());
        let err = decode_frame_from_slice(&bad_tag).unwrap_err();
        assert!(matches!(err, TransportError::ProtocolError { .. }));
        assert!(err.to_string().contains("0xfe"));

        let mut bad_eof = Vec::new();
        bad_eof.extend_from_slice(&TRANSPORT_MAGIC);
        bad_eof.push(FrameTag::StdinEof as u8);
        bad_eof.extend_from_slice(&1u32.to_be_bytes());
        bad_eof.push(0x00);
        let eof_err = decode_frame_from_slice(&bad_eof).unwrap_err();
        assert!(matches!(eof_err, TransportError::ProtocolError { .. }));
    }

    #[test]
    fn frame_rejects_truncated_header_and_payload_and_non_protocol_banner() {
        // Non-protocol remote shell MOTD / error banner.
        let banner = b"Welcome to Ubuntu 24.04 LTS\nbash: wells: command not found\n";
        let err = decode_frame_from_slice(banner).unwrap_err();
        assert!(matches!(err, TransportError::ProtocolError { .. }));
        assert!(err.to_string().contains("Welcome to Ubuntu"));

        // Truncated header after valid magic prefix.
        let trunc_hdr = &TRANSPORT_MAGIC[..3];
        let err = decode_frame_from_slice(trunc_hdr).unwrap_err();
        assert!(matches!(err, TransportError::Disconnected { .. }));

        // Truncated payload.
        let mut wire = encode_frame(&Frame::StdoutChunk(vec![1, 2, 3, 4, 5])).unwrap();
        wire.pop();
        let err = decode_frame_from_slice(&wire).unwrap_err();
        assert!(matches!(err, TransportError::Disconnected { .. }));
    }

    #[tokio::test]
    async fn async_read_frame_handles_clean_eof_truncated_and_banner() {
        let mut empty: &[u8] = b"";
        assert_eq!(read_frame(&mut empty).await.unwrap(), None);

        let mut banner: &[u8] = b"Permission denied (publickey).\n";
        let err = read_frame(&mut banner).await.unwrap_err();
        assert!(matches!(err, TransportError::ProtocolError { .. }));
        assert!(err.to_string().contains("Permission denied"));

        let mut partial_hdr: &[u8] = b"WLTR\x01\x00";
        let err = read_frame(&mut partial_hdr).await.unwrap_err();
        assert!(matches!(err, TransportError::Disconnected { .. }));

        let mut wire = encode_frame(&Frame::StdinChunk(vec![0, 255, 42])).unwrap();
        wire.truncate(wire.len() - 1);
        let mut slice: &[u8] = &wire;
        let err = read_frame(&mut slice).await.unwrap_err();
        assert!(matches!(err, TransportError::Disconnected { .. }));
    }

    // -----------------------------------------------------------------------
    // Trusted Transport Command Validation Unit Tests
    // -----------------------------------------------------------------------

    #[test]
    fn validate_transport_command_accepts_valid_and_rejects_unsafe_inputs() {
        let valid_cases = vec![
            vec!["wells", "transport", "stdio"],
            vec![
                "docker",
                "exec",
                "-i",
                "my-ctr",
                "wells",
                "transport",
                "stdio",
            ],
            vec![
                "kubectl",
                "exec",
                "-i",
                "pod-1",
                "--",
                "wells",
                "transport",
                "stdio",
            ],
            vec![
                "/usr/bin/ssh",
                "-T",
                "dev@host",
                "--",
                "wells",
                "transport",
                "stdio",
            ],
        ];
        for case in valid_cases {
            let argv: Vec<String> = case.into_iter().map(str::to_owned).collect();
            assert_eq!(validate_transport_command(&argv).unwrap(), argv);
        }

        // Empty argv
        assert!(validate_transport_command(&[]).is_err());
        // Empty executable
        assert!(validate_transport_command(&["".to_owned()]).is_err());
        assert!(validate_transport_command(&["   ".to_owned()]).is_err());
        // Leading/trailing whitespace in argv[0]
        assert!(validate_transport_command(&[" ssh".to_owned()]).is_err());
        // Option flag as executable
        assert!(validate_transport_command(&["-oProxyCommand=evil".to_owned()]).is_err());
        // Control chars / newline / NUL in argv[0] or args
        assert!(validate_transport_command(&["ssh\nwhoami".to_owned()]).is_err());
        assert!(validate_transport_command(&["ssh\0evil".to_owned()]).is_err());
        assert!(validate_transport_command(&["ssh".to_owned(), "arg\0tail".to_owned()]).is_err());
        // Too many args
        let too_many: Vec<String> = (0..=MAX_TRANSPORT_ARGV_LEN)
            .map(|i| format!("arg{i}"))
            .collect();
        assert!(validate_transport_command(&too_many).is_err());
        // Oversized single arg
        let oversized = vec!["ssh".to_owned(), "a".repeat(MAX_TRANSPORT_ARG_BYTES + 1)];
        assert!(validate_transport_command(&oversized).is_err());
    }

    #[test]
    fn parse_transport_command_args_handles_single_string_and_repeated_argv() {
        let single = vec!["docker exec -i devbox wells transport stdio".to_owned()];
        assert_eq!(
            parse_transport_command_args(&single).unwrap(),
            vec![
                "docker",
                "exec",
                "-i",
                "devbox",
                "wells",
                "transport",
                "stdio"
            ]
        );

        let repeated = vec![
            "docker".to_owned(),
            "exec".to_owned(),
            "-i".to_owned(),
            "my container".to_owned(),
            "wells".to_owned(),
            "transport".to_owned(),
            "stdio".to_owned(),
        ];
        assert_eq!(parse_transport_command_args(&repeated).unwrap(), repeated);

        // Reject shell injection in single-string form
        for bad in [
            "ssh host; rm -rf /",
            "ssh host && id",
            "ssh $(whoami)@host",
            "ssh `id`@host",
            "ssh host | cat",
            "ssh host\nwhoami",
        ] {
            assert!(
                parse_transport_command_args(&[bad.to_owned()]).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn build_machine_transport_command_uses_custom_or_safe_ssh_default() {
        let mut cfg = MachineConfig::new(
            "dev@gpu.internal",
            Some("gpu"),
            Some(2222),
            None,
            PathBuf::from("/tmp/m-gpu.sock"),
        )
        .unwrap();
        cfg.ssh_bin = Some("/usr/bin/ssh".to_owned());
        cfg.extra_ssh_args = vec!["-J".to_owned(), "bastion".to_owned()];

        let ssh_cmd = build_machine_transport_command(&cfg, 12).unwrap();
        assert_eq!(ssh_cmd[0], "/usr/bin/ssh");
        assert!(ssh_cmd.contains(&"-T".to_owned()));
        assert!(ssh_cmd.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert!(ssh_cmd.contains(&"BatchMode=yes".to_owned()));
        assert!(ssh_cmd.contains(&"2222".to_owned()));
        assert!(ssh_cmd.contains(&"bastion".to_owned()));
        assert_eq!(
            &ssh_cmd[ssh_cmd.len() - 5..],
            &["--", "dev@gpu.internal", "wells", "transport", "stdio"]
        );

        cfg.transport_command = Some(vec![
            "docker".to_owned(),
            "exec".to_owned(),
            "-i".to_owned(),
            "gpu-ctr".to_owned(),
            "wells".to_owned(),
            "transport".to_owned(),
            "stdio".to_owned(),
        ]);
        let custom_cmd = build_machine_transport_command(&cfg, 12).unwrap();
        assert_eq!(custom_cmd[0], "docker");
        assert_eq!(custom_cmd[3], "gpu-ctr");
    }

    // -----------------------------------------------------------------------
    // Version Compatibility Matrix & Exit Code Mapping Unit Tests
    // -----------------------------------------------------------------------

    #[test]
    fn version_compatibility_matrix() {
        assert!(check_transport_version_compatibility("1.0.0", "1.0.0").is_compatible());
        assert!(check_transport_version_compatibility("1.0.0", "1.2.3").is_compatible());
        assert!(check_transport_version_compatibility("1.4.0", "1.0.9").is_compatible());

        assert!(!check_transport_version_compatibility("1.0.0", "2.0.0").is_compatible());
        assert!(!check_transport_version_compatibility("2.0.0", "1.0.0").is_compatible());
        assert!(!check_transport_version_compatibility("1.0.0", "0.9.0").is_compatible());
        assert!(!check_transport_version_compatibility("1.0.0", "not-a-semver").is_compatible());
        assert!(!check_transport_version_compatibility("invalid", "1.0.0").is_compatible());
    }

    #[test]
    fn exit_code_and_signal_mapping() {
        assert_eq!(
            ExecOutcome {
                exit_code: Some(0),
                signal: None,
                cancelled: false,
                timed_out: false,
            }
            .cli_exit_code(),
            0
        );
        assert_eq!(
            ExecOutcome {
                exit_code: Some(42),
                signal: None,
                cancelled: false,
                timed_out: false,
            }
            .cli_exit_code(),
            42
        );
        assert_eq!(
            ExecOutcome {
                exit_code: None,
                signal: Some(15), // SIGTERM
                cancelled: false,
                timed_out: false,
            }
            .cli_exit_code(),
            143
        );
        assert_eq!(
            ExecOutcome {
                exit_code: None,
                signal: Some(9), // SIGKILL
                cancelled: false,
                timed_out: false,
            }
            .cli_exit_code(),
            137
        );
        assert_eq!(
            ExecOutcome {
                exit_code: None,
                signal: Some(15),
                cancelled: true,
                timed_out: false,
            }
            .cli_exit_code(),
            EXIT_CODE_CANCELLED
        );
        assert_eq!(
            ExecOutcome {
                exit_code: None,
                signal: Some(9),
                cancelled: false,
                timed_out: true,
            }
            .cli_exit_code(),
            EXIT_CODE_TIMEOUT
        );

        assert_eq!(
            TransportError::VersionMismatch {
                local: "1.0.0".to_owned(),
                remote: "2.0.0".to_owned(),
                message: "mismatch".to_owned(),
            }
            .cli_exit_code(),
            EXIT_CODE_VERSION_MISMATCH
        );
        assert_eq!(
            TransportError::Disconnected {
                message: "eof".to_owned(),
            }
            .cli_exit_code(),
            EXIT_CODE_DISCONNECTED
        );
        assert_eq!(
            TransportError::ProtocolError {
                message: "bad magic".to_owned(),
            }
            .cli_exit_code(),
            EXIT_CODE_PROTOCOL_ERROR
        );
        assert_eq!(
            TransportError::InvalidCommand {
                reason: "empty".to_owned(),
            }
            .cli_exit_code(),
            EXIT_CODE_INVALID_COMMAND
        );
    }

    // -----------------------------------------------------------------------
    // In-Memory Duplex Protocol Handshake & Disconnect Tests
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn duplex_handshake_rejects_major_version_mismatch() {
        let (c_to_s_w, c_to_s_r) = tokio::io::duplex(4096);
        let (s_to_c_w, s_to_c_r) = tokio::io::duplex(4096);

        let server = tokio::spawn(async move {
            serve_stdio_transport_with_version(c_to_s_r, s_to_c_w, "2.0.0", "2.0.0").await
        });

        let client_err = match StdioTransportClient::connect_streams_with_version(
            s_to_c_r,
            c_to_s_w,
            "1.0.0",
            "0.1.0",
            Duration::from_secs(2),
        )
        .await
        {
            Ok(_) => panic!("expected VersionMismatch error"),
            Err(err) => err,
        };

        assert!(matches!(
            client_err,
            TransportError::VersionMismatch {
                ref local,
                ref remote,
                ..
            } if local == "1.0.0" && remote == "2.0.0"
        ));
        assert_eq!(client_err.cli_exit_code(), EXIT_CODE_VERSION_MISMATCH);

        let server_res = server.await.unwrap();
        assert!(matches!(
            server_res,
            Err(TransportError::VersionMismatch { .. })
        ));
    }

    #[tokio::test]
    async fn duplex_handshake_rejects_non_protocol_banner_from_remote_shell() {
        let (c_to_s_w, mut c_to_s_r) = tokio::io::duplex(4096);
        let (mut s_to_c_w, s_to_c_r) = tokio::io::duplex(4096);

        let fake_remote = tokio::spawn(async move {
            let _ = read_frame(&mut c_to_s_r).await;
            let _ = s_to_c_w
                .write_all(b"bash: wells: command not found\n")
                .await;
            let _ = s_to_c_w.shutdown().await;
        });

        let err =
            match StdioTransportClient::connect_streams(s_to_c_r, c_to_s_w, Duration::from_secs(2))
                .await
            {
                Ok(_) => panic!("expected ProtocolError"),
                Err(err) => err,
            };
        assert!(matches!(err, TransportError::ProtocolError { .. }));
        assert!(err.to_string().contains("bash: wells"));
        let _ = fake_remote.await;
    }

    #[tokio::test]
    async fn duplex_handshake_abrupt_eof_reports_disconnected() {
        let (c_to_s_w, mut c_to_s_r) = tokio::io::duplex(4096);
        let (s_to_c_w, s_to_c_r) = tokio::io::duplex(4096);

        let fake_remote = tokio::spawn(async move {
            let _ = read_frame(&mut c_to_s_r).await;
            drop(s_to_c_w);
        });

        let err =
            match StdioTransportClient::connect_streams(s_to_c_r, c_to_s_w, Duration::from_secs(2))
                .await
            {
                Ok(_) => panic!("expected Disconnected"),
                Err(err) => err,
            };
        assert!(matches!(err, TransportError::Disconnected { .. }));
        let _ = fake_remote.await;
    }

    #[test]
    fn validate_exec_argv_rejects_empty_control_and_nul_bytes() {
        assert!(validate_exec_argv(&[]).is_err());
        assert!(validate_exec_argv(&["".to_owned()]).is_err());
        assert!(validate_exec_argv(&["   ".to_owned()]).is_err());
        assert!(validate_exec_argv(&["echo\nhi".to_owned()]).is_err());
        assert!(validate_exec_argv(&["echo\0".to_owned()]).is_err());
        assert!(validate_exec_argv(&["echo".to_owned(), "a\0b".to_owned()]).is_err());

        assert!(
            validate_exec_argv(&[
                "/usr/bin/env".to_owned(),
                "-u".to_owned(),
                "FOO".to_owned(),
                "hello world".to_owned(),
            ])
            .is_ok()
        );
    }

    #[test]
    fn decode_rejects_malformed_json_in_control_frames() {
        for tag in [
            FrameTag::Hello,
            FrameTag::HelloAck,
            FrameTag::ExecStart,
            FrameTag::Cancel,
            FrameTag::ExecExit,
            FrameTag::Error,
        ] {
            let mut raw = Vec::new();
            raw.extend_from_slice(&TRANSPORT_MAGIC);
            raw.push(tag as u8);
            let bad = b"{not-valid-json";
            raw.extend_from_slice(&(bad.len() as u32).to_be_bytes());
            raw.extend_from_slice(bad);
            let err = decode_frame_from_slice(&raw).unwrap_err();
            assert!(
                matches!(err, TransportError::ProtocolError { .. }),
                "expected ProtocolError for malformed {tag:?}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn duplex_compatible_minor_version_and_cancel_roundtrip() {
        let (c_to_s_w, c_to_s_r) = tokio::io::duplex(16 * 1024);
        let (s_to_c_w, s_to_c_r) = tokio::io::duplex(16 * 1024);

        let server = tokio::spawn(async move {
            serve_stdio_transport_with_version(c_to_s_r, s_to_c_w, "1.3.0", "0.2.0").await
        });

        let client = StdioTransportClient::connect_streams_with_version(
            s_to_c_r,
            c_to_s_w,
            "1.0.0",
            "0.1.0",
            Duration::from_secs(2),
        )
        .await
        .expect("compatible minor version handshake should succeed");
        assert_eq!(client.remote_hello().protocol_version, "1.3.0");
        assert!(client.remote_hello().compatible);

        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let input: &[u8] = b"\x00hello\xff\n";
        let outcome = client
            .exec(
                ExecRequest {
                    argv: vec!["/bin/cat".to_owned()],
                    cwd: None,
                    env: BTreeMap::new(),
                },
                Some(input),
                &mut stdout,
                &mut stderr,
                Some(Duration::from_secs(5)),
                cancel_rx,
            )
            .await
            .expect("duplex exec cat");

        assert!(outcome.success());
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(stdout, input);
        assert!(stderr.is_empty());
        server.await.unwrap().expect("server exits cleanly");
    }
}

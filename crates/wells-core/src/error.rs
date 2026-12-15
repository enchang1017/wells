//! Error types returned by `wells-core` daemon, path resolution, and IPC client APIs.

use std::path::PathBuf;

use thiserror::Error;
use wells_protocol::{JsonRpcError, ProtocolError};

/// Errors produced by `wells-core` runtime, daemon server, and IPC client operations.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Unix Domain Socket path is empty or malformed.
    #[error("invalid Unix socket path {path:?}: {reason}")]
    InvalidSocketPath {
        /// The rejected socket path.
        path: PathBuf,
        /// Explanation of why the path is invalid.
        reason: String,
    },

    /// Unix Domain Socket path exceeds macOS `sockaddr_un.sun_path` limit (104 bytes incl. NUL).
    #[error(
        "Unix socket path {path:?} is {len} bytes (plus NUL), exceeding macOS limit of {limit} bytes"
    )]
    SocketPathTooLong {
        /// The rejected socket path.
        path: PathBuf,
        /// Byte length of the path (excluding NUL).
        len: usize,
        /// Platform `sun_path` limit (104 bytes on macOS).
        limit: usize,
    },

    /// A live daemon is already bound and responsive on the target Unix socket.
    #[error("wells daemon is already running on {socket_path:?}{}", format_optional_pid(*pid))]
    DaemonAlreadyRunning {
        /// Active Unix socket path.
        socket_path: PathBuf,
        /// PID of the running daemon if reported.
        pid: Option<u32>,
    },

    /// Target Unix socket is unreachable (daemon is not running).
    #[error("wells daemon is not running (socket: {socket_path:?})")]
    DaemonNotRunning {
        /// Target Unix socket path.
        socket_path: PathBuf,
    },

    /// Socket exists and refuses connections, but the recorded PID is still alive.
    #[error("refusing to unlink socket {socket_path:?}: recorded PID {pid} is still alive")]
    StaleSocketUnsafe {
        /// Path of the conflicting socket file.
        socket_path: PathBuf,
        /// Alive PID recorded in the PID file.
        pid: u32,
    },

    /// Detached daemon process exited before becoming ready to answer RPC pings.
    #[error(
        "detached daemon exited early ({status}) before becoming ready; check log: {log_path:?}"
    )]
    DaemonExitedEarly {
        /// Exit status string of the child process.
        status: String,
        /// Path to the daemon log file.
        log_path: PathBuf,
    },

    /// Detached daemon did not answer `server.ping` within the startup timeout.
    #[error(
        "timed out after {timeout_ms}ms waiting for daemon on {socket_path:?}; check log: {log_path:?}"
    )]
    DaemonStartTimeout {
        /// Target Unix socket path.
        socket_path: PathBuf,
        /// Timeout duration in milliseconds.
        timeout_ms: u64,
        /// Path to the daemon log file.
        log_path: PathBuf,
    },

    /// Daemon did not complete graceful shutdown before the stop timeout elapsed.
    #[error("timed out after {timeout_ms}ms waiting for daemon on {socket_path:?} to stop")]
    DaemonStopTimeout {
        /// Target Unix socket path.
        socket_path: PathBuf,
        /// Timeout duration in milliseconds.
        timeout_ms: u64,
    },

    /// Timed out waiting for an RPC response over the Unix socket.
    #[error("RPC call {method:?} timed out after {timeout_ms}ms")]
    RpcTimeout {
        /// Method name that timed out.
        method: String,
        /// Timeout duration in milliseconds.
        timeout_ms: u64,
    },

    /// A response arrived on the socket, but its id does not match the in-flight request.
    #[error("RPC call {method:?} received response id {actual}, expected {expected}")]
    ResponseIdMismatch {
        /// Method name that was in flight.
        method: String,
        /// Request id this client is waiting for.
        expected: u64,
        /// Id found on the response frame (`"null"` when the frame omitted it).
        actual: String,
    },

    /// Connection closed before a complete RPC response was received.
    #[error("Unix socket connection closed unexpectedly while awaiting response for {method:?}")]
    ConnectionClosed {
        /// Method name in flight when EOF occurred.
        method: String,
    },

    /// Server returned a structured JSON-RPC 2.0 error response.
    #[error("JSON-RPC error ({}): {}", .0.code, .0.message)]
    RpcError(JsonRpcError),

    /// PID file contained invalid or unparseable contents.
    #[error("invalid PID file {path:?}: {detail}")]
    InvalidPidFile {
        /// Path to the corrupt PID file.
        path: PathBuf,
        /// Reason parsing failed.
        detail: String,
    },

    /// Unknown or unsupported named terminal key in `session.send`.
    #[error("unknown named key {key:?}")]
    InvalidKey {
        /// The unrecognized key name.
        key: String,
    },

    /// `HOME` is unset, so the default `~/Library/LaunchAgents` plist path cannot be resolved.
    #[error("cannot resolve ~/Library/LaunchAgents: HOME is not set (pass --plist-path instead)")]
    HomeDirUnavailable,

    /// The `launchctl` executable could not be started.
    #[error("failed to run launchctl at {program:?}: {source}")]
    LaunchctlSpawn {
        /// Path of the `launchctl` executable that failed to start.
        program: PathBuf,
        /// Underlying OS error.
        source: std::io::Error,
    },

    /// `launchctl` exited unsuccessfully.
    #[error("`launchctl {command}` failed ({}): {stderr}", format_exit_code(*code))]
    LaunchctlFailed {
        /// Space-joined `launchctl` arguments.
        command: String,
        /// Exit code, if the process was not killed by a signal.
        code: Option<i32>,
        /// Trimmed standard error output.
        stderr: String,
    },

    /// Persistent JSON state file exists but could not be parsed or serialized.
    #[error("invalid state file {path:?}: {detail}")]
    InvalidStateFile {
        /// Path to the state file.
        path: PathBuf,
        /// Reason parsing or serialization failed.
        detail: String,
    },

    /// Session ID contains characters that are unsafe to use as a file name.
    #[error("session id {id:?} is not a safe state file name (allowed: A-Z a-z 0-9 _ -)")]
    UnsafeSessionId {
        /// The rejected session identifier.
        id: String,
    },

    /// Team ID or recipe name contains characters that are unsafe to use as a file name.
    #[error("team id {id:?} is not a safe identifier (allowed: A-Z a-z 0-9 _ -)")]
    UnsafeTeamId {
        /// The rejected team identifier.
        id: String,
    },

    /// Requested team could not be found in the persistent team store.
    #[error("team not found: {target:?}")]
    TeamNotFound {
        /// The unresolved team identifier or name.
        target: String,
    },

    /// Multiple teams matched a short team ID prefix.
    #[error("ambiguous team prefix {target:?}; matches: {}", candidates.join(", "))]
    AmbiguousTeam {
        /// The ambiguous team prefix.
        target: String,
        /// Candidate team IDs that matched.
        candidates: Vec<String>,
    },

    /// Invalid team definition, recipe, or operation input.
    #[error("invalid team configuration: {detail}")]
    InvalidTeamConfig {
        /// Human-readable reason.
        detail: String,
    },

    /// Template name contains characters that are unsafe or could cause path traversal.
    #[error(
        "template name {name:?} is not a safe identifier (allowed: A-Z a-z 0-9 . _ -, no leading '.' or '..')"
    )]
    UnsafeTemplateName {
        /// The rejected template name.
        name: String,
    },

    /// Requested single-task template could not be found in project or personal directories.
    #[error("template not found: {name:?}")]
    TemplateNotFound {
        /// The unresolved template name.
        name: String,
    },

    /// Template file exists but its frontmatter, JSON, or fields are invalid.
    #[error("invalid template{}: {detail}", format_optional_path(path.as_deref()))]
    InvalidTemplate {
        /// Source file path when available.
        path: Option<PathBuf>,
        /// Human-readable validation or parse error.
        detail: String,
    },

    /// Git worktree creation failed or target directory is not a valid git repository.
    #[error("git worktree failed: {detail}")]
    GitWorktreeFailed {
        /// Human-readable explanation.
        detail: String,
    },

    /// The child exited, but `SessionExited` was not written. The session stays running.
    #[error("failed to persist session exit; leaving sessions running")]
    ExitNotPersisted,

    /// Wire protocol encoding, decoding, or validation error.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),

    /// Underlying OS I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn format_exit_code(code: Option<i32>) -> String {
    match code {
        Some(c) => format!("exit code {c}"),
        None => "terminated by signal".to_owned(),
    }
}

fn format_optional_pid(pid: Option<u32>) -> String {
    match pid {
        Some(p) => format!(" (pid {p})"),
        None => String::new(),
    }
}

fn format_optional_path(path: Option<&std::path::Path>) -> String {
    match path {
        Some(p) => format!(" {}", p.display()),
        None => String::new(),
    }
}

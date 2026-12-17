//! Cross-machine file workflows: safe read, binary copy/send, atomic write, overwrite preview,
//! optimistic concurrency (`expected_sha256` / `SourceChanged`), exact replace, and remote
//! attachment staging (F46, ADR-0026).

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use crate::machine_mgmt::parse_semver_triple;
use crate::osc_recovery::{Sha256Hasher, sha256_hex};
use crate::paths::RuntimePaths;
use crate::transport::{
    CancelRequest, DEFAULT_CANCEL_GRACE_MS, DEFAULT_STREAM_CHUNK_BYTES, Frame, TransportError,
    read_frame, write_frame,
};

/// Default maximum byte size permitted when staging an attachment (16 MiB).
pub const DEFAULT_ATTACHMENT_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum UTF-8 file size for generating a line-by-line overwrite diff preview (2 MiB).
pub const MAX_PREVIEW_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of diff output lines emitted in an [`OverwritePreview`].
pub const MAX_DIFF_LINES: usize = 120;

/// Hidden sibling temporary file prefix used for crash-safe atomic writes.
pub const WELLS_TMP_PREFIX: &str = ".wells-tmp-";

/// Subdirectory inside the wells state directory used for private attachment staging.
pub const ATTACHMENTS_DIR_NAME: &str = "attachments";

/// Maximum length of a sanitized attachment filename.
const MAX_ATTACHMENT_FILENAME_LEN: usize = 128;

/// Distinct non-zero CLI exit codes for file workflow error classes.
pub const FILE_EXIT_CODE_AMBIGUOUS_PATH: u8 = 2;
pub const FILE_EXIT_CODE_NOT_FOUND: u8 = 3;
pub const FILE_EXIT_CODE_SOURCE_CHANGED: u8 = 4;
pub const FILE_EXIT_CODE_AMBIGUOUS_MATCH: u8 = 5;
pub const FILE_EXIT_CODE_TARGET_EXISTS: u8 = 6;
pub const FILE_EXIT_CODE_ATTACHMENT_TOO_LARGE: u8 = 7;
pub const FILE_EXIT_CODE_CHECKSUM_MISMATCH: u8 = 8;
pub const FILE_EXIT_CODE_INTERRUPTED: u8 = 9;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static ATTACHMENT_SEQ: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors produced by local and cross-machine file workflow operations.
#[derive(Debug, Error)]
pub enum FileWorkflowError {
    #[error("ambiguous or invalid file path {path:?}: {reason}")]
    AmbiguousPath { path: String, reason: String },

    #[error("file not found: {path:?}")]
    NotFound { path: String },

    #[error("target path is a directory, not a regular file: {path:?}")]
    IsDirectory { path: String },

    #[error(
        "source file {path:?} changed concurrently (expected sha256={expected}, actual={})",
        actual.as_deref().unwrap_or("<missing>")
    )]
    SourceChanged {
        path: String,
        expected: String,
        actual: Option<String>,
    },

    #[error(
        "target file {path:?} already exists (inspect with --preview, pass --expected-sha256, or --force to overwrite)"
    )]
    TargetAlreadyExists { path: String },

    #[error("exact replace target text not found in {path:?}")]
    TargetNotFound { path: String },

    #[error(
        "exact replace target matched {count} occurrences in {path:?} (provide more context or pass --all)"
    )]
    AmbiguousMatch { path: String, count: usize },

    #[error("invalid input: {reason}")]
    InvalidInput { reason: String },

    #[error("file {path:?} is not valid UTF-8 text")]
    InvalidUtf8 { path: String },

    #[error("attachment size ({size} bytes) exceeds maximum allowed ({max_bytes} bytes)")]
    AttachmentTooLarge { size: u64, max_bytes: u64 },

    #[error("transfer checksum mismatch (expected sha256={expected}, actual={actual})")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("file transfer interrupted before completion: {reason}")]
    TransferInterrupted { reason: String },

    #[error("file workflow transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("file I/O error{}: {message}", path.as_deref().map(|p| format!(" ({p:?})")).unwrap_or_default())]
    Io {
        path: Option<String>,
        message: String,
    },
}

impl FileWorkflowError {
    /// Machine-readable error kind for `--json` output and remote error propagation.
    pub fn kind_code(&self) -> &'static str {
        match self {
            Self::AmbiguousPath { .. } => "ambiguous_path",
            Self::NotFound { .. } => "not_found",
            Self::IsDirectory { .. } => "is_directory",
            Self::SourceChanged { .. } => "source_changed",
            Self::TargetAlreadyExists { .. } => "target_already_exists",
            Self::TargetNotFound { .. } => "target_not_found",
            Self::AmbiguousMatch { .. } => "ambiguous_match",
            Self::InvalidInput { .. } => "invalid_input",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::AttachmentTooLarge { .. } => "attachment_too_large",
            Self::ChecksumMismatch { .. } => "checksum_mismatch",
            Self::TransferInterrupted { .. } => "transfer_interrupted",
            Self::Transport(err) => err.kind_code(),
            Self::Io { .. } => "io",
        }
    }

    /// Maps the error to a deterministic non-zero CLI exit code.
    pub fn cli_exit_code(&self) -> u8 {
        match self {
            Self::AmbiguousPath { .. } | Self::InvalidInput { .. } | Self::InvalidUtf8 { .. } => {
                FILE_EXIT_CODE_AMBIGUOUS_PATH
            }
            Self::NotFound { .. } | Self::TargetNotFound { .. } => FILE_EXIT_CODE_NOT_FOUND,
            Self::SourceChanged { .. } => FILE_EXIT_CODE_SOURCE_CHANGED,
            Self::AmbiguousMatch { .. } => FILE_EXIT_CODE_AMBIGUOUS_MATCH,
            Self::TargetAlreadyExists { .. } => FILE_EXIT_CODE_TARGET_EXISTS,
            Self::AttachmentTooLarge { .. } => FILE_EXIT_CODE_ATTACHMENT_TOO_LARGE,
            Self::ChecksumMismatch { .. } => FILE_EXIT_CODE_CHECKSUM_MISMATCH,
            Self::TransferInterrupted { .. } => FILE_EXIT_CODE_INTERRUPTED,
            Self::Transport(err) => err.cli_exit_code(),
            Self::IsDirectory { .. } | Self::Io { .. } => 1,
        }
    }

    /// Converts a local [`FileWorkflowError`] into a wire-serializable [`FileRemoteError`].
    pub fn to_remote_error(&self) -> FileRemoteError {
        match self {
            Self::AmbiguousPath { path, reason } => FileRemoteError::AmbiguousPath {
                path: path.clone(),
                reason: reason.clone(),
            },
            Self::NotFound { path } => FileRemoteError::NotFound { path: path.clone() },
            Self::IsDirectory { path } => FileRemoteError::IsDirectory { path: path.clone() },
            Self::SourceChanged {
                path,
                expected,
                actual,
            } => FileRemoteError::SourceChanged {
                path: path.clone(),
                expected: expected.clone(),
                actual: actual.clone(),
            },
            Self::TargetAlreadyExists { path } => {
                FileRemoteError::TargetAlreadyExists { path: path.clone() }
            }
            Self::TargetNotFound { path } => FileRemoteError::TargetNotFound { path: path.clone() },
            Self::AmbiguousMatch { path, count } => FileRemoteError::AmbiguousMatch {
                path: path.clone(),
                count: *count,
            },
            Self::InvalidInput { reason } => FileRemoteError::InvalidInput {
                reason: reason.clone(),
            },
            Self::InvalidUtf8 { path } => FileRemoteError::InvalidUtf8 { path: path.clone() },
            Self::AttachmentTooLarge { size, max_bytes } => FileRemoteError::AttachmentTooLarge {
                size: *size,
                max_bytes: *max_bytes,
            },
            Self::ChecksumMismatch { expected, actual } => FileRemoteError::ChecksumMismatch {
                expected: expected.clone(),
                actual: actual.clone(),
            },
            Self::TransferInterrupted { reason } => FileRemoteError::TransferInterrupted {
                reason: reason.clone(),
            },
            Self::Transport(err) => FileRemoteError::Io {
                path: None,
                message: err.to_string(),
            },
            Self::Io { path, message } => FileRemoteError::Io {
                path: path.clone(),
                message: message.clone(),
            },
        }
    }
}

/// Wire-serializable error payload returned inside [`FileOpResponse::Error`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum FileRemoteError {
    AmbiguousPath {
        path: String,
        reason: String,
    },
    NotFound {
        path: String,
    },
    IsDirectory {
        path: String,
    },
    SourceChanged {
        path: String,
        expected: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actual: Option<String>,
    },
    TargetAlreadyExists {
        path: String,
    },
    TargetNotFound {
        path: String,
    },
    AmbiguousMatch {
        path: String,
        count: usize,
    },
    InvalidInput {
        reason: String,
    },
    InvalidUtf8 {
        path: String,
    },
    AttachmentTooLarge {
        size: u64,
        max_bytes: u64,
    },
    ChecksumMismatch {
        expected: String,
        actual: String,
    },
    TransferInterrupted {
        reason: String,
    },
    Io {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        message: String,
    },
}

impl From<FileRemoteError> for FileWorkflowError {
    fn from(err: FileRemoteError) -> Self {
        match err {
            FileRemoteError::AmbiguousPath { path, reason } => Self::AmbiguousPath { path, reason },
            FileRemoteError::NotFound { path } => Self::NotFound { path },
            FileRemoteError::IsDirectory { path } => Self::IsDirectory { path },
            FileRemoteError::SourceChanged {
                path,
                expected,
                actual,
            } => Self::SourceChanged {
                path,
                expected,
                actual,
            },
            FileRemoteError::TargetAlreadyExists { path } => Self::TargetAlreadyExists { path },
            FileRemoteError::TargetNotFound { path } => Self::TargetNotFound { path },
            FileRemoteError::AmbiguousMatch { path, count } => Self::AmbiguousMatch { path, count },
            FileRemoteError::InvalidInput { reason } => Self::InvalidInput { reason },
            FileRemoteError::InvalidUtf8 { path } => Self::InvalidUtf8 { path },
            FileRemoteError::AttachmentTooLarge { size, max_bytes } => {
                Self::AttachmentTooLarge { size, max_bytes }
            }
            FileRemoteError::ChecksumMismatch { expected, actual } => {
                Self::ChecksumMismatch { expected, actual }
            }
            FileRemoteError::TransferInterrupted { reason } => Self::TransferInterrupted { reason },
            FileRemoteError::Io { path, message } => Self::Io { path, message },
        }
    }
}

fn io_err(path: Option<&Path>, err: std::io::Error) -> FileWorkflowError {
    match err.kind() {
        ErrorKind::NotFound => FileWorkflowError::NotFound {
            path: path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<unknown>".to_owned()),
        },
        ErrorKind::IsADirectory => FileWorkflowError::IsDirectory {
            path: path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<unknown>".to_owned()),
        },
        _ => FileWorkflowError::Io {
            path: path.map(|p| p.display().to_string()),
            message: err.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Wire Request & Response Types
// ---------------------------------------------------------------------------

/// Structured file workflow request sent inside `Frame::FileOpStart`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileOpRequest {
    Read {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default)]
        offset: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
    },
    Write {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_sha256: Option<String>,
        #[serde(default)]
        create_only: bool,
        #[serde(default)]
        create_parents: bool,
        /// When true (used by `wells file send` without `--force`), refuses to overwrite an
        /// existing file unless `expected_sha256` is supplied.
        #[serde(default)]
        require_overwrite_guard: bool,
        #[serde(default)]
        preview: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_sha256: Option<String>,
    },
    Replace {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        old: String,
        new: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_sha256: Option<String>,
        #[serde(default)]
        preview: bool,
        #[serde(default)]
        replace_all: bool,
    },
    StageAttachment {
        filename: String,
        max_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staging_dir_override: Option<String>,
    },
}

/// Metadata returned by a file read operation (bytes are streamed separately or returned locally).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadMeta {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<u64>,
    pub offset: u64,
    pub bytes_read: u64,
    pub truncated: bool,
}

/// Complete local or remote file read output (metadata + slice bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReadResult {
    pub meta: FileReadMeta,
    pub bytes: Vec<u8>,
}

/// Structured dry-run preview produced by `--preview` on `send`, `write`, or `replace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverwritePreview {
    pub path: String,
    pub target_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_size: Option<u64>,
    pub new_sha256: String,
    pub new_size: u64,
    pub bytes_delta: i64,
    pub unchanged: bool,
    pub is_binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacements: Option<usize>,
}

/// Result returned after an atomic `write` or `send` completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWriteResult {
    pub path: String,
    pub created: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_sha256: Option<String>,
    pub sha256: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<u64>,
}

/// Result returned after an atomic exact `replace` completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReplaceResult {
    pub path: String,
    pub replacements: usize,
    pub previous_sha256: String,
    pub sha256: String,
    pub previous_size: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

/// Result returned after staging an attachment onto the target machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedAttachment {
    pub path: String,
    pub shell_escaped_path: String,
    pub filename: String,
    pub size: u64,
    pub sha256: String,
    pub staging_dir: String,
}

/// Structured outcome returned inside `Frame::FileOpResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileOpResponse {
    Read(FileReadMeta),
    Write(FileWriteResult),
    Preview(OverwritePreview),
    Replace(FileReplaceResult),
    StageAttachment(StagedAttachment),
    Error(FileRemoteError),
}

// ---------------------------------------------------------------------------
// Pure Logic: Path Validation, SHA-256 Normalization, Filename Sanitization,
// Shell Escaping, Exact Replace & Unified Diff Preview
// ---------------------------------------------------------------------------

/// Validates that `raw` represents an explicit, unambiguous target file path.
///
/// Rules:
/// - Rejects empty or whitespace-only paths, NUL bytes, and ASCII/Unicode control characters.
/// - Rejects unexpanded tilde paths (`~`, `~/...`, `~user/...`).
/// - Rejects directory-like trailing slashes (`/`), root `/`, and any `.` / `..` traversal or
///   dot-only segments.
/// - Accepts absolute paths directly.
/// - Accepts relative paths **only** when an explicit, valid absolute `cwd` is supplied.
pub fn validate_file_path(raw: &str, cwd: Option<&Path>) -> Result<PathBuf, FileWorkflowError> {
    if raw.trim().is_empty() {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "file path must not be empty or whitespace".to_owned(),
        });
    }
    if raw.bytes().any(|b| b == 0) || raw.chars().any(char::is_control) {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "file path must not contain NUL or control characters".to_owned(),
        });
    }
    if is_unexpanded_tilde(raw) {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "unexpanded tilde (~) path is ambiguous across machines; pass an explicit absolute path".to_owned(),
        });
    }
    if raw.ends_with('/') {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "path ends with '/' and refers to a directory, not a file".to_owned(),
        });
    }
    // Check raw slash-delimited segments directly because `Path::components()` normalizes away
    // non-leading `.` segments (e.g., `/tmp/.` and `/tmp/./foo`).
    for seg in raw.split('/') {
        if seg == ".." {
            return Err(FileWorkflowError::AmbiguousPath {
                path: raw.to_owned(),
                reason: "path must not contain '..' traversal segments".to_owned(),
            });
        }
        if seg == "." {
            return Err(FileWorkflowError::AmbiguousPath {
                path: raw.to_owned(),
                reason: "path must not contain ambiguous '.' segments; pass an explicit path"
                    .to_owned(),
            });
        }
    }

    let raw_path = Path::new(raw);
    for comp in raw_path.components() {
        match comp {
            Component::ParentDir => {
                return Err(FileWorkflowError::AmbiguousPath {
                    path: raw.to_owned(),
                    reason: "path must not contain '..' traversal segments".to_owned(),
                });
            }
            Component::CurDir => {
                return Err(FileWorkflowError::AmbiguousPath {
                    path: raw.to_owned(),
                    reason: "path must not contain ambiguous '.' segments; pass an explicit path"
                        .to_owned(),
                });
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {}
        }
    }

    let resolved = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        let Some(base) = cwd else {
            return Err(FileWorkflowError::AmbiguousPath {
                path: raw.to_owned(),
                reason: "relative path is ambiguous across machines; pass an explicit absolute path or --cwd".to_owned(),
            });
        };
        let validated_cwd = validate_cwd_path(base)?;
        validated_cwd.join(raw_path)
    };

    if resolved.file_name().is_none() {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "path does not name a file".to_owned(),
        });
    }

    Ok(resolved)
}

fn validate_cwd_path(cwd: &Path) -> Result<PathBuf, FileWorkflowError> {
    let raw = cwd.to_string_lossy();
    if raw.trim().is_empty() {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.into_owned(),
            reason: "--cwd must not be empty".to_owned(),
        });
    }
    if raw.bytes().any(|b| b == 0) || raw.chars().any(char::is_control) {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.into_owned(),
            reason: "--cwd must not contain NUL or control characters".to_owned(),
        });
    }
    if is_unexpanded_tilde(&raw) {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.into_owned(),
            reason: "--cwd must not use unexpanded tilde (~)".to_owned(),
        });
    }
    if !cwd.is_absolute() {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.into_owned(),
            reason: "--cwd must be an explicit absolute directory path".to_owned(),
        });
    }
    if raw.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.into_owned(),
            reason: "--cwd must not contain '.' or '..' segments".to_owned(),
        });
    }
    for comp in cwd.components() {
        if matches!(comp, Component::ParentDir | Component::CurDir) {
            return Err(FileWorkflowError::AmbiguousPath {
                path: raw.into_owned(),
                reason: "--cwd must not contain '.' or '..' segments".to_owned(),
            });
        }
    }
    Ok(cwd.to_path_buf())
}

fn is_unexpanded_tilde(raw: &str) -> bool {
    if raw == "~" || raw.starts_with("~/") {
        return true;
    }
    if let Some(rest) = raw.strip_prefix('~')
        && let Some((user, _)) = rest.split_once('/')
    {
        return !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    }
    false
}

/// Validates and normalizes an `--expected-sha256` hex digest to lowercase 64-character hex.
pub fn validate_expected_sha256(hex: &str) -> Result<String, FileWorkflowError> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(FileWorkflowError::InvalidInput {
            reason: format!(
                "invalid expected SHA-256 {hex:?}: expected exactly 64 hexadecimal characters"
            ),
        });
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Sanitizes an attachment filename so it is guaranteed to be a safe, single-component leaf
/// filename with no path traversal, separators, NULs, control characters, or shell-hostile chars.
pub fn sanitize_attachment_filename(raw: &str) -> Result<String, FileWorkflowError> {
    if raw.trim().is_empty() {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "attachment filename must not be empty".to_owned(),
        });
    }
    if raw.bytes().any(|b| b == 0) || raw.chars().any(char::is_control) {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "attachment filename must not contain NUL or control characters".to_owned(),
        });
    }
    if raw.contains('/') || raw.contains('\\') || raw == "." || raw == ".." {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason:
                "attachment filename must be a plain leaf name without path separators or traversal"
                    .to_owned(),
        });
    }

    let trimmed = raw.trim();
    let mut sanitized = String::with_capacity(trimmed.len());
    let mut prev_underscore = false;
    for ch in trimmed.chars() {
        let safe = ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-');
        if safe {
            sanitized.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            sanitized.push('_');
            prev_underscore = true;
        }
    }

    // Strip leading dots/hyphens/underscores to avoid hidden dotfiles or CLI option lookalikes.
    let stripped = sanitized.trim_start_matches(['.', '-', '_']);
    let stripped = stripped.trim_end_matches('_');
    if stripped.is_empty() || stripped == "." || stripped == ".." {
        return Err(FileWorkflowError::AmbiguousPath {
            path: raw.to_owned(),
            reason: "attachment filename has no safe alphanumeric characters".to_owned(),
        });
    }

    // Enforce max length while preserving file extension where possible.
    if stripped.len() <= MAX_ATTACHMENT_FILENAME_LEN {
        return Ok(stripped.to_owned());
    }

    if let Some((stem, ext)) = stripped.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 16
    {
        let keep_stem = MAX_ATTACHMENT_FILENAME_LEN.saturating_sub(ext.len() + 1);
        let truncated_stem = &stem[..keep_stem.min(stem.len())];
        if !truncated_stem.is_empty() {
            return Ok(format!("{truncated_stem}.{ext}"));
        }
    }

    Ok(stripped[..MAX_ATTACHMENT_FILENAME_LEN].to_owned())
}

/// Escapes a string for safe POSIX shell pasting (matching `F32` / `ADR-0018` semantics).
pub fn shell_escape_str(raw: &str) -> String {
    if raw.is_empty() {
        return "''".to_owned();
    }

    if raw.chars().any(char::is_control) {
        let mut out = String::with_capacity(raw.len() + 8);
        out.push_str("$'");
        for ch in raw.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_ascii_control() => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\x{:02x}", c as u32);
                }
                c if c.is_control() => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('\'');
        return out;
    }

    let safe_unquoted = !raw.starts_with('-')
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        });
    if safe_unquoted {
        return raw.to_owned();
    }

    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Escapes a filesystem [`Path`] for safe POSIX shell pasting.
pub fn shell_escape_path(path: &Path) -> String {
    shell_escape_str(&path.to_string_lossy())
}

/// Returns `true` when `path` is a hidden sibling temp file created by [`AtomicTempFile`].
pub fn is_wells_temp_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.starts_with(WELLS_TMP_PREFIX))
}

/// Pure output of [`apply_exact_replace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactReplaceOutcome {
    pub updated_content: String,
    pub replacements: usize,
    pub preview: OverwritePreview,
}

/// Performs exact substring replacement with uniqueness checking and diff preview generation.
pub fn apply_exact_replace(
    path: &str,
    original: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<ExactReplaceOutcome, FileWorkflowError> {
    if old.is_empty() {
        return Err(FileWorkflowError::InvalidInput {
            reason: "--old target string must not be empty".to_owned(),
        });
    }

    let match_count = original.match_indices(old).count();
    if match_count == 0 {
        return Err(FileWorkflowError::TargetNotFound {
            path: path.to_owned(),
        });
    }
    if match_count > 1 && !replace_all {
        return Err(FileWorkflowError::AmbiguousMatch {
            path: path.to_owned(),
            count: match_count,
        });
    }

    let updated = if replace_all {
        original.replace(old, new)
    } else {
        original.replacen(old, new, 1)
    };

    let old_sha = sha256_hex(original.as_bytes());
    let new_sha = sha256_hex(updated.as_bytes());
    let mut preview = build_overwrite_preview(
        path,
        Some((original.as_bytes(), old_sha, original.len() as u64)),
        Some(updated.as_bytes()),
        new_sha,
        updated.len() as u64,
    );
    preview.replacements = Some(match_count);

    Ok(ExactReplaceOutcome {
        updated_content: updated,
        replacements: match_count,
        preview,
    })
}

/// Builds a structured [`OverwritePreview`] comparing optional current file content against
/// proposed new content (including a concise unified line diff for UTF-8 text within size bounds).
pub fn build_overwrite_preview(
    path: &str,
    current: Option<(&[u8], String, u64)>,
    proposed_bytes: Option<&[u8]>,
    new_sha256: String,
    new_size: u64,
) -> OverwritePreview {
    let (target_exists, current_sha256, current_size, current_bytes) = match current {
        Some((bytes, sha, size)) => (true, Some(sha), Some(size), Some(bytes)),
        None => (false, None, None, None),
    };

    let base_size = current_size.unwrap_or(0);
    let bytes_delta =
        (new_size as i128 - base_size as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    let unchanged = current_sha256.as_deref() == Some(new_sha256.as_str());

    let current_text = match current_bytes {
        Some(b) if b.len() <= MAX_PREVIEW_TEXT_BYTES => std::str::from_utf8(b).ok(),
        Some(_) => None,
        None => Some(""),
    };
    let proposed_text = match proposed_bytes {
        Some(b) if b.len() <= MAX_PREVIEW_TEXT_BYTES => std::str::from_utf8(b).ok(),
        _ => None,
    };

    let (is_binary, diff) = match (current_text, proposed_text) {
        (Some(old_str), Some(new_str)) => {
            let diff_str = if unchanged {
                Some(String::new())
            } else {
                Some(generate_unified_diff(old_str, new_str, MAX_DIFF_LINES))
            };
            (false, diff_str)
        }
        _ => {
            let looks_binary = current_bytes.is_some_and(|b| {
                b.len() <= MAX_PREVIEW_TEXT_BYTES && std::str::from_utf8(b).is_err()
            }) || proposed_bytes.is_some_and(|b| {
                b.len() <= MAX_PREVIEW_TEXT_BYTES && std::str::from_utf8(b).is_err()
            });
            (looks_binary, None)
        }
    };

    OverwritePreview {
        path: path.to_owned(),
        target_exists,
        current_sha256,
        current_size,
        new_sha256,
        new_size,
        bytes_delta,
        unchanged,
        is_binary,
        diff,
        replacements: None,
    }
}

/// Generates a concise unified line diff between `old_text` and `new_text`, capped at `max_lines`.
pub fn generate_unified_diff(old_text: &str, new_text: &str, max_lines: usize) -> String {
    if old_text == new_text {
        return String::new();
    }

    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old_lines.len() - suffix;
    let new_mid_end = new_lines.len() - suffix;

    let ctx_before_start = prefix.saturating_sub(2);
    let ctx_after_end_old = (old_mid_end + 2).min(old_lines.len());

    let old_start_1 = ctx_before_start + 1;
    let old_count = ctx_after_end_old - ctx_before_start;
    let new_start_1 = ctx_before_start + 1;
    let new_count = (new_mid_end + (ctx_after_end_old - old_mid_end)) - ctx_before_start;

    let mut lines: Vec<String> = Vec::new();
    lines.push("--- current".to_owned());
    lines.push("+++ proposed".to_owned());
    lines.push(format!(
        "@@ -{old_start_1},{old_count} +{new_start_1},{new_count} @@"
    ));

    for line in &old_lines[ctx_before_start..prefix] {
        lines.push(format!(" {line}"));
    }
    for line in &old_lines[prefix..old_mid_end] {
        lines.push(format!("-{line}"));
    }
    for line in &new_lines[prefix..new_mid_end] {
        lines.push(format!("+{line}"));
    }
    for line in &old_lines[old_mid_end..ctx_after_end_old] {
        lines.push(format!(" {line}"));
    }

    if lines.len() > max_lines && max_lines > 1 {
        let omitted = lines.len() - (max_lines - 1);
        lines.truncate(max_lines - 1);
        lines.push(format!("... ({omitted} more diff lines truncated)"));
    }

    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Crash-Safe Atomic Temp File Guard (Zero Half-Written Files)
// ---------------------------------------------------------------------------

/// RAII hidden sibling temporary file (`.wells-tmp-<pid>-<seq>-<nonce>`).
///
/// Unless [`AtomicTempFile::commit`] succeeds, [`Drop`] immediately unlinks the temp file so
/// aborted transfers, I/O errors, concurrency aborts, or panics never leave partial files behind.
pub struct AtomicTempFile {
    path: PathBuf,
    file: Option<File>,
    committed: bool,
}

impl AtomicTempFile {
    /// Creates a unique hidden sibling temp file in `parent_dir` with POSIX `mode`.
    pub fn create_in(parent_dir: &Path, mode: u32) -> Result<Self, FileWorkflowError> {
        for _ in 0..32 {
            let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos();
            let temp_name = format!("{WELLS_TMP_PREFIX}{}-{seq}-{nonce:08x}", std::process::id());
            let temp_path = parent_dir.join(temp_name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&temp_path)
            {
                Ok(file) => {
                    // Enforce explicit mode regardless of process umask when private 0o600 is requested.
                    if mode == 0o600 {
                        let _ = fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600));
                    }
                    return Ok(Self {
                        path: temp_path,
                        file: Some(file),
                        committed: false,
                    });
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(io_err(Some(&temp_path), err)),
            }
        }
        Err(FileWorkflowError::Io {
            path: Some(parent_dir.display().to_string()),
            message: "failed to allocate unique sibling temp file after retries".to_owned(),
        })
    }

    /// Returns the temporary file's path on disk.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes `bytes` to the underlying temporary file.
    pub fn write_all(&mut self, bytes: &[u8]) -> Result<(), FileWorkflowError> {
        let file = self.file.as_mut().ok_or_else(|| FileWorkflowError::Io {
            path: Some(self.path.display().to_string()),
            message: "temp file handle already closed".to_owned(),
        })?;
        file.write_all(bytes)
            .map_err(|err| io_err(Some(&self.path), err))
    }

    /// Flushes and `fsync`s the temp file without committing (useful before a final concurrency
    /// check prior to [`AtomicTempFile::commit`]).
    pub fn sync_data_and_close(&mut self) -> Result<(), FileWorkflowError> {
        if let Some(mut file) = self.file.take() {
            file.flush().map_err(|err| io_err(Some(&self.path), err))?;
            file.sync_all()
                .map_err(|err| io_err(Some(&self.path), err))?;
        }
        Ok(())
    }

    /// Syncs and atomically renames the temp file into `target`.
    ///
    /// If rename fails (e.g., `target` is a directory or permission denied), `committed` stays
    /// `false` and [`Drop`] immediately deletes the temp file.
    pub fn commit(mut self, target: &Path) -> Result<(), FileWorkflowError> {
        self.sync_data_and_close()?;
        fs::rename(&self.path, target).map_err(|err| io_err(Some(target), err))?;
        self.committed = true;
        if let Some(parent) = target.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

impl Drop for AtomicTempFile {
    fn drop(&mut self) {
        if !self.committed {
            drop(self.file.take());
            let _ = fs::remove_file(&self.path);
        }
    }
}

// ---------------------------------------------------------------------------
// File Hashing & Snapshot Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FileSnapshot {
    sha256: String,
    size: u64,
    mode: u32,
    mtime_ms: Option<u64>,
}

fn metadata_mtime_ms(meta: &fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

/// Computes the streaming SHA-256 hex digest and exact byte size of a regular file on disk.
pub fn hash_file_sha256(path: &Path) -> Result<(String, u64), FileWorkflowError> {
    let snap = inspect_existing_file(path)?.ok_or_else(|| FileWorkflowError::NotFound {
        path: path.display().to_string(),
    })?;
    Ok((snap.sha256, snap.size))
}

fn inspect_existing_file(path: &Path) -> Result<Option<FileSnapshot>, FileWorkflowError> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_err(Some(path), err)),
    };
    if meta.is_dir() {
        return Err(FileWorkflowError::IsDirectory {
            path: path.display().to_string(),
        });
    }
    let mode = meta.permissions().mode() & 0o777;
    let mtime_ms = metadata_mtime_ms(&meta);

    let mut file = File::open(path).map_err(|err| io_err(Some(path), err))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; DEFAULT_STREAM_CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|err| io_err(Some(path), err))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }

    Ok(Some(FileSnapshot {
        sha256: hasher.finalize_hex(),
        size: total,
        mode,
        mtime_ms,
    }))
}

fn verify_write_preconditions(
    target: &Path,
    expected_sha256: Option<&str>,
    create_only: bool,
    require_overwrite_guard: bool,
    snapshot: Option<&FileSnapshot>,
) -> Result<(), FileWorkflowError> {
    let path_str = target.display().to_string();
    if create_only && snapshot.is_some() {
        return Err(FileWorkflowError::TargetAlreadyExists { path: path_str });
    }
    if let Some(expected) = expected_sha256 {
        match snapshot {
            Some(snap) if snap.sha256 == expected => {}
            Some(snap) => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: expected.to_owned(),
                    actual: Some(snap.sha256.clone()),
                });
            }
            None => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: expected.to_owned(),
                    actual: None,
                });
            }
        }
    } else if require_overwrite_guard && snapshot.is_some() {
        return Err(FileWorkflowError::TargetAlreadyExists { path: path_str });
    }
    Ok(())
}

fn verify_commit_concurrency(
    target: &Path,
    expected_sha256: Option<&str>,
    create_only: bool,
    initial_snapshot: Option<&FileSnapshot>,
) -> Result<(), FileWorkflowError> {
    let current = inspect_existing_file(target)?;
    let path_str = target.display().to_string();

    if create_only && current.is_some() {
        return Err(FileWorkflowError::TargetAlreadyExists { path: path_str });
    }

    if let Some(expected) = expected_sha256 {
        match current {
            Some(snap) if snap.sha256 == expected => return Ok(()),
            Some(snap) => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: expected.to_owned(),
                    actual: Some(snap.sha256),
                });
            }
            None => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: expected.to_owned(),
                    actual: None,
                });
            }
        }
    }

    // Even when `--expected-sha256` was not supplied, if the destination existed at the start of
    // the transfer and mutated out-of-band before commit, abort rather than silently clobbering.
    if let Some(initial) = initial_snapshot {
        match current {
            Some(ref snap) if snap.sha256 == initial.sha256 => {}
            Some(snap) => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: initial.sha256.clone(),
                    actual: Some(snap.sha256),
                });
            }
            None => {
                return Err(FileWorkflowError::SourceChanged {
                    path: path_str,
                    expected: initial.sha256.clone(),
                    actual: None,
                });
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Local File Operations
// ---------------------------------------------------------------------------

/// Options controlling local or remote atomic write / send.
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    pub expected_sha256: Option<String>,
    pub create_only: bool,
    pub create_parents: bool,
    pub require_overwrite_guard: bool,
}

/// Outcome of a local write or preview operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOrPreview {
    Written(FileWriteResult),
    Preview(OverwritePreview),
}

/// Reads a file slice locally while computing the full file's exact SHA-256, size, and mtime.
pub fn local_read_file(
    raw_path: &str,
    cwd: Option<&Path>,
    offset: u64,
    limit: Option<u64>,
) -> Result<FileReadResult, FileWorkflowError> {
    let target = validate_file_path(raw_path, cwd)?;
    let snap = inspect_existing_file(&target)?.ok_or_else(|| FileWorkflowError::NotFound {
        path: target.display().to_string(),
    })?;

    let mut file = File::open(&target).map_err(|err| io_err(Some(&target), err))?;
    let mut bytes = Vec::new();
    let truncated;

    if offset >= snap.size {
        truncated = false;
    } else {
        file.seek(SeekFrom::Start(offset))
            .map_err(|err| io_err(Some(&target), err))?;
        let remaining = snap.size - offset;
        let to_read = match limit {
            Some(lim) => remaining.min(lim),
            None => remaining,
        };
        truncated = offset + to_read < snap.size;
        let cap = usize::try_from(to_read).unwrap_or(0).min(16 * 1024 * 1024);
        bytes.reserve(cap);
        file.take(to_read)
            .read_to_end(&mut bytes)
            .map_err(|err| io_err(Some(&target), err))?;
    }

    let meta = FileReadMeta {
        path: target.display().to_string(),
        sha256: snap.sha256,
        size: snap.size,
        mtime_ms: snap.mtime_ms,
        offset,
        bytes_read: bytes.len() as u64,
        truncated,
    };

    Ok(FileReadResult { meta, bytes })
}

/// Locally previews or atomically writes bytes from `reader` into `raw_path`.
///
/// Guarantees zero half-written files and zero leftover `.wells-tmp-*` files on any failure.
pub fn local_write_file_from_reader<R: Read>(
    raw_path: &str,
    cwd: Option<&Path>,
    mut reader: R,
    opts: &WriteOptions,
    preview: bool,
) -> Result<WriteOrPreview, FileWorkflowError> {
    let target = validate_file_path(raw_path, cwd)?;
    let expected = match opts.expected_sha256.as_deref() {
        Some(hex) => Some(validate_expected_sha256(hex)?),
        None => None,
    };

    let initial_snapshot = inspect_existing_file(&target)?;
    if !preview {
        verify_write_preconditions(
            &target,
            expected.as_deref(),
            opts.create_only,
            opts.require_overwrite_guard,
            initial_snapshot.as_ref(),
        )?;
    }

    if preview {
        let mut hasher = Sha256Hasher::new();
        let mut proposed_sample = Vec::new();
        let mut proposed_overflow = false;
        let mut new_size: u64 = 0;
        let mut buf = [0u8; DEFAULT_STREAM_CHUNK_BYTES];
        loop {
            let n =
                reader
                    .read(&mut buf)
                    .map_err(|err| FileWorkflowError::TransferInterrupted {
                        reason: err.to_string(),
                    })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            new_size += n as u64;
            if !proposed_overflow {
                if proposed_sample.len() + n <= MAX_PREVIEW_TEXT_BYTES {
                    proposed_sample.extend_from_slice(&buf[..n]);
                } else {
                    proposed_overflow = true;
                    proposed_sample.clear();
                }
            }
        }
        let new_sha = hasher.finalize_hex();
        let current_bytes = match initial_snapshot.as_ref() {
            Some(snap) if snap.size <= MAX_PREVIEW_TEXT_BYTES as u64 => {
                Some(fs::read(&target).map_err(|err| io_err(Some(&target), err))?)
            }
            _ => None,
        };
        let current_arg = initial_snapshot.as_ref().map(|snap| {
            let slice: &[u8] = current_bytes.as_deref().unwrap_or(&[]);
            (slice, snap.sha256.clone(), snap.size)
        });
        let proposed_arg = if proposed_overflow {
            None
        } else {
            Some(proposed_sample.as_slice())
        };
        let preview_obj = build_overwrite_preview(
            &target.display().to_string(),
            current_arg,
            proposed_arg,
            new_sha,
            new_size,
        );
        return Ok(WriteOrPreview::Preview(preview_obj));
    }

    let parent = target
        .parent()
        .ok_or_else(|| FileWorkflowError::AmbiguousPath {
            path: target.display().to_string(),
            reason: "target file path has no parent directory".to_owned(),
        })?;
    if opts.create_parents {
        fs::create_dir_all(parent).map_err(|err| io_err(Some(parent), err))?;
    } else if !parent.is_dir() {
        return Err(FileWorkflowError::NotFound {
            path: parent.display().to_string(),
        });
    }

    let mode = initial_snapshot.as_ref().map(|s| s.mode).unwrap_or(0o644);
    let mut temp = AtomicTempFile::create_in(parent, mode)?;
    let mut hasher = Sha256Hasher::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; DEFAULT_STREAM_CHUNK_BYTES];

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| FileWorkflowError::TransferInterrupted {
                reason: err.to_string(),
            })?;
        if n == 0 {
            break;
        }
        temp.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        total += n as u64;
    }

    temp.sync_data_and_close()?;
    verify_commit_concurrency(
        &target,
        expected.as_deref(),
        opts.create_only,
        initial_snapshot.as_ref(),
    )?;
    temp.commit(&target)?;

    let mtime_ms = fs::metadata(&target)
        .ok()
        .and_then(|m| metadata_mtime_ms(&m));
    Ok(WriteOrPreview::Written(FileWriteResult {
        path: target.display().to_string(),
        created: initial_snapshot.is_none(),
        previous_sha256: initial_snapshot.map(|s| s.sha256),
        sha256: hasher.finalize_hex(),
        size: total,
        mtime_ms,
    }))
}

/// Convenience wrapper for writing an in-memory byte slice atomically.
pub fn local_write_file_bytes(
    raw_path: &str,
    cwd: Option<&Path>,
    bytes: &[u8],
    opts: &WriteOptions,
    preview: bool,
) -> Result<WriteOrPreview, FileWorkflowError> {
    local_write_file_from_reader(raw_path, cwd, std::io::Cursor::new(bytes), opts, preview)
}

/// Outcome of a local exact-replace or preview operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceOrPreview {
    Replaced(FileReplaceResult),
    Preview(OverwritePreview),
}

/// Performs local exact substring replacement with optimistic concurrency and atomic commit.
pub fn local_replace_file(
    raw_path: &str,
    cwd: Option<&Path>,
    old: &str,
    new: &str,
    expected_sha256: Option<&str>,
    preview: bool,
    replace_all: bool,
) -> Result<ReplaceOrPreview, FileWorkflowError> {
    let target = validate_file_path(raw_path, cwd)?;
    if old.is_empty() {
        return Err(FileWorkflowError::InvalidInput {
            reason: "--old target string must not be empty".to_owned(),
        });
    }
    let expected = match expected_sha256 {
        Some(hex) => Some(validate_expected_sha256(hex)?),
        None => None,
    };

    let meta = match fs::metadata(&target) {
        Ok(m) => m,
        Err(err) => return Err(io_err(Some(&target), err)),
    };
    if meta.is_dir() {
        return Err(FileWorkflowError::IsDirectory {
            path: target.display().to_string(),
        });
    }
    let mode = meta.permissions().mode() & 0o777;

    let raw_bytes = fs::read(&target).map_err(|err| io_err(Some(&target), err))?;
    let current_sha = sha256_hex(&raw_bytes);
    let current_size = raw_bytes.len() as u64;

    if let Some(ref exp) = expected
        && *exp != current_sha
    {
        return Err(FileWorkflowError::SourceChanged {
            path: target.display().to_string(),
            expected: exp.clone(),
            actual: Some(current_sha),
        });
    }

    let original = String::from_utf8(raw_bytes).map_err(|_| FileWorkflowError::InvalidUtf8 {
        path: target.display().to_string(),
    })?;

    let outcome = apply_exact_replace(
        &target.display().to_string(),
        &original,
        old,
        new,
        replace_all,
    )?;

    if preview {
        return Ok(ReplaceOrPreview::Preview(outcome.preview));
    }

    let parent = target
        .parent()
        .ok_or_else(|| FileWorkflowError::AmbiguousPath {
            path: target.display().to_string(),
            reason: "target file path has no parent directory".to_owned(),
        })?;
    let mut temp = AtomicTempFile::create_in(parent, mode)?;
    temp.write_all(outcome.updated_content.as_bytes())?;
    temp.sync_data_and_close()?;

    // Re-verify destination SHA-256 immediately before rename so concurrent out-of-band edits
    // cannot be clobbered between read and commit.
    let recheck = inspect_existing_file(&target)?;
    match recheck {
        Some(snap) if snap.sha256 == current_sha => {}
        Some(snap) => {
            return Err(FileWorkflowError::SourceChanged {
                path: target.display().to_string(),
                expected: current_sha,
                actual: Some(snap.sha256),
            });
        }
        None => {
            return Err(FileWorkflowError::SourceChanged {
                path: target.display().to_string(),
                expected: current_sha,
                actual: None,
            });
        }
    }

    temp.commit(&target)?;
    let mtime_ms = fs::metadata(&target)
        .ok()
        .and_then(|m| metadata_mtime_ms(&m));

    Ok(ReplaceOrPreview::Replaced(FileReplaceResult {
        path: target.display().to_string(),
        replacements: outcome.replacements,
        previous_sha256: current_sha,
        sha256: outcome.preview.new_sha256,
        previous_size: current_size,
        size: outcome.preview.new_size,
        mtime_ms,
        diff: outcome.preview.diff,
    }))
}

/// Resolves the private attachment staging directory (`<state_dir>/attachments` by default).
pub fn resolve_attachment_staging_dir(
    override_dir: Option<&Path>,
) -> Result<PathBuf, FileWorkflowError> {
    if let Some(dir) = override_dir {
        let validated = validate_cwd_path(dir)?;
        return Ok(validated);
    }
    if let Ok(paths) = RuntimePaths::resolve(None) {
        return Ok(paths.state_dir.join(ATTACHMENTS_DIR_NAME));
    }
    Ok(std::env::temp_dir().join(format!("wells-{ATTACHMENTS_DIR_NAME}")))
}

fn ensure_private_staging_dir(dir: &Path) -> Result<(), FileWorkflowError> {
    fs::create_dir_all(dir).map_err(|err| io_err(Some(dir), err))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| io_err(Some(dir), err))?;
    Ok(())
}

fn next_staged_attachment_path(staging_dir: &Path, sanitized_filename: &str) -> PathBuf {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    staging_dir.join(format!("{now_ms}-{pid}-{seq}-{sanitized_filename}"))
}

/// Locally stages an attachment stream into a `0700` private directory as a `0600` file,
/// enforcing `max_bytes` and guaranteeing zero leftover temp files on error or oversize input.
pub fn local_stage_attachment_from_reader<R: Read>(
    raw_filename: &str,
    mut reader: R,
    max_bytes: u64,
    staging_dir_override: Option<&Path>,
) -> Result<StagedAttachment, FileWorkflowError> {
    if max_bytes == 0 {
        return Err(FileWorkflowError::InvalidInput {
            reason: "--max-bytes must be greater than 0".to_owned(),
        });
    }
    let sanitized = sanitize_attachment_filename(raw_filename)?;
    let staging_dir = resolve_attachment_staging_dir(staging_dir_override)?;
    ensure_private_staging_dir(&staging_dir)?;

    let mut temp = AtomicTempFile::create_in(&staging_dir, 0o600)?;
    let mut hasher = Sha256Hasher::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; DEFAULT_STREAM_CHUNK_BYTES];

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| FileWorkflowError::TransferInterrupted {
                reason: err.to_string(),
            })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(FileWorkflowError::AttachmentTooLarge {
                size: total,
                max_bytes,
            });
        }
        temp.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
    }

    let dest = next_staged_attachment_path(&staging_dir, &sanitized);
    temp.commit(&dest)?;
    let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o600));

    let path_str = dest.display().to_string();
    Ok(StagedAttachment {
        shell_escaped_path: shell_escape_path(&dest),
        path: path_str,
        filename: sanitized,
        size: total,
        sha256: hasher.finalize_hex(),
        staging_dir: staging_dir.display().to_string(),
    })
}

// ---------------------------------------------------------------------------
// Remote Stdio Transport Server Handler (`wells transport stdio`)
// ---------------------------------------------------------------------------

/// Handles a `Frame::FileOpStart(request)` directly inside the `wells transport stdio` server.
pub(crate) async fn serve_remote_file_op<R, W>(
    request: FileOpRequest,
    mut reader: R,
    mut writer: W,
) -> Result<(), TransportError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    match request {
        FileOpRequest::Read {
            path,
            cwd,
            offset,
            limit,
        } => {
            let cwd_buf = cwd.map(PathBuf::from);
            let res = tokio::task::spawn_blocking(move || {
                local_read_file(&path, cwd_buf.as_deref(), offset, limit)
            })
            .await
            .map_err(|e| TransportError::ProtocolError {
                message: format!("remote read worker panicked: {e}"),
            })?;

            match res {
                Ok(read_res) => {
                    for chunk in read_res.bytes.chunks(DEFAULT_STREAM_CHUNK_BYTES) {
                        write_frame(&mut writer, &Frame::StdoutChunk(chunk.to_vec())).await?;
                    }
                    write_frame(
                        &mut writer,
                        &Frame::FileOpResult(FileOpResponse::Read(read_res.meta)),
                    )
                    .await?;
                    writer
                        .flush()
                        .await
                        .map_err(|e| TransportError::Disconnected {
                            message: format!("failed to flush read result: {e}"),
                        })?;
                    Ok(())
                }
                Err(err) => send_remote_file_error(&mut writer, err).await,
            }
        }

        FileOpRequest::Write {
            path,
            cwd,
            expected_sha256,
            create_only,
            create_parents,
            require_overwrite_guard,
            preview,
            upload_size,
            upload_sha256,
        } => {
            let cwd_buf = cwd.map(PathBuf::from);
            let outcome = serve_remote_write(
                &path,
                cwd_buf.as_deref(),
                expected_sha256.as_deref(),
                create_only,
                create_parents,
                require_overwrite_guard,
                preview,
                upload_size,
                upload_sha256.as_deref(),
                &mut reader,
            )
            .await;

            match outcome {
                Ok(resp) => {
                    write_frame(&mut writer, &Frame::FileOpResult(resp)).await?;
                    writer
                        .flush()
                        .await
                        .map_err(|e| TransportError::Disconnected {
                            message: format!("failed to flush write result: {e}"),
                        })?;
                    Ok(())
                }
                Err(err) => send_remote_file_error(&mut writer, err).await,
            }
        }

        FileOpRequest::Replace {
            path,
            cwd,
            old,
            new,
            expected_sha256,
            preview,
            replace_all,
        } => {
            let cwd_buf = cwd.map(PathBuf::from);
            let res = tokio::task::spawn_blocking(move || {
                local_replace_file(
                    &path,
                    cwd_buf.as_deref(),
                    &old,
                    &new,
                    expected_sha256.as_deref(),
                    preview,
                    replace_all,
                )
            })
            .await
            .map_err(|e| TransportError::ProtocolError {
                message: format!("remote replace worker panicked: {e}"),
            })?;

            match res {
                Ok(ReplaceOrPreview::Preview(p)) => {
                    write_frame(
                        &mut writer,
                        &Frame::FileOpResult(FileOpResponse::Preview(p)),
                    )
                    .await?;
                    writer
                        .flush()
                        .await
                        .map_err(|e| TransportError::Disconnected {
                            message: format!("failed to flush replace preview: {e}"),
                        })?;
                    Ok(())
                }
                Ok(ReplaceOrPreview::Replaced(r)) => {
                    write_frame(
                        &mut writer,
                        &Frame::FileOpResult(FileOpResponse::Replace(r)),
                    )
                    .await?;
                    writer
                        .flush()
                        .await
                        .map_err(|e| TransportError::Disconnected {
                            message: format!("failed to flush replace result: {e}"),
                        })?;
                    Ok(())
                }
                Err(err) => send_remote_file_error(&mut writer, err).await,
            }
        }

        FileOpRequest::StageAttachment {
            filename,
            max_bytes,
            upload_size,
            upload_sha256,
            staging_dir_override,
        } => {
            let dir_buf = staging_dir_override.map(PathBuf::from);
            let outcome = serve_remote_stage_attachment(
                &filename,
                max_bytes,
                upload_size,
                upload_sha256.as_deref(),
                dir_buf.as_deref(),
                &mut reader,
            )
            .await;

            match outcome {
                Ok(staged) => {
                    write_frame(
                        &mut writer,
                        &Frame::FileOpResult(FileOpResponse::StageAttachment(staged)),
                    )
                    .await?;
                    writer
                        .flush()
                        .await
                        .map_err(|e| TransportError::Disconnected {
                            message: format!("failed to flush stage-attachment result: {e}"),
                        })?;
                    Ok(())
                }
                Err(err) => send_remote_file_error(&mut writer, err).await,
            }
        }
    }
}

async fn send_remote_file_error<W: AsyncWrite + Unpin>(
    writer: &mut W,
    err: FileWorkflowError,
) -> Result<(), TransportError> {
    let frame = Frame::FileOpResult(FileOpResponse::Error(err.to_remote_error()));
    let _ = write_frame(writer, &frame).await;
    let _ = writer.flush().await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn serve_remote_write<R: AsyncRead + Unpin>(
    raw_path: &str,
    cwd: Option<&Path>,
    expected_sha256: Option<&str>,
    create_only: bool,
    create_parents: bool,
    require_overwrite_guard: bool,
    preview: bool,
    upload_size: Option<u64>,
    upload_sha256: Option<&str>,
    reader: &mut R,
) -> Result<FileOpResponse, FileWorkflowError> {
    let target = validate_file_path(raw_path, cwd)?;
    let expected = match expected_sha256 {
        Some(hex) => Some(validate_expected_sha256(hex)?),
        None => None,
    };
    let expected_upload_sha = match upload_sha256 {
        Some(hex) => Some(validate_expected_sha256(hex)?),
        None => None,
    };

    let initial_snapshot = inspect_existing_file(&target)?;
    if !preview {
        verify_write_preconditions(
            &target,
            expected.as_deref(),
            create_only,
            require_overwrite_guard,
            initial_snapshot.as_ref(),
        )?;
    }

    if preview {
        let mut hasher = Sha256Hasher::new();
        let mut proposed_sample = Vec::new();
        let mut proposed_overflow = false;
        let mut new_size: u64 = 0;

        loop {
            match read_frame(reader).await? {
                Some(Frame::StdinChunk(bytes)) => {
                    hasher.update(&bytes);
                    new_size += bytes.len() as u64;
                    if !proposed_overflow {
                        if proposed_sample.len() + bytes.len() <= MAX_PREVIEW_TEXT_BYTES {
                            proposed_sample.extend_from_slice(&bytes);
                        } else {
                            proposed_overflow = true;
                            proposed_sample.clear();
                        }
                    }
                }
                Some(Frame::StdinEof) => break,
                Some(Frame::Cancel(_)) => {
                    return Err(FileWorkflowError::TransferInterrupted {
                        reason: "preview cancelled by client".to_owned(),
                    });
                }
                Some(other) => {
                    return Err(FileWorkflowError::TransferInterrupted {
                        reason: format!("unexpected frame {:?} during preview upload", other.tag()),
                    });
                }
                None => {
                    return Err(FileWorkflowError::TransferInterrupted {
                        reason: "peer closed stream before StdinEof during preview".to_owned(),
                    });
                }
            }
        }

        let new_sha = hasher.finalize_hex();
        verify_upload_integrity(
            upload_size,
            expected_upload_sha.as_deref(),
            new_size,
            &new_sha,
        )?;

        let current_bytes = match initial_snapshot.as_ref() {
            Some(snap) if snap.size <= MAX_PREVIEW_TEXT_BYTES as u64 => {
                Some(fs::read(&target).map_err(|err| io_err(Some(&target), err))?)
            }
            _ => None,
        };
        let current_arg = initial_snapshot.as_ref().map(|snap| {
            let slice: &[u8] = current_bytes.as_deref().unwrap_or(&[]);
            (slice, snap.sha256.clone(), snap.size)
        });
        let proposed_arg = if proposed_overflow {
            None
        } else {
            Some(proposed_sample.as_slice())
        };
        let preview_obj = build_overwrite_preview(
            &target.display().to_string(),
            current_arg,
            proposed_arg,
            new_sha,
            new_size,
        );
        return Ok(FileOpResponse::Preview(preview_obj));
    }

    let parent = target
        .parent()
        .ok_or_else(|| FileWorkflowError::AmbiguousPath {
            path: target.display().to_string(),
            reason: "target file path has no parent directory".to_owned(),
        })?;
    if create_parents {
        fs::create_dir_all(parent).map_err(|err| io_err(Some(parent), err))?;
    } else if !parent.is_dir() {
        return Err(FileWorkflowError::NotFound {
            path: parent.display().to_string(),
        });
    }

    let mode = initial_snapshot.as_ref().map(|s| s.mode).unwrap_or(0o644);
    let mut temp = AtomicTempFile::create_in(parent, mode)?;
    let mut hasher = Sha256Hasher::new();
    let mut total: u64 = 0;

    loop {
        match read_frame(reader).await? {
            Some(Frame::StdinChunk(bytes)) => {
                temp.write_all(&bytes)?;
                hasher.update(&bytes);
                total += bytes.len() as u64;
            }
            Some(Frame::StdinEof) => break,
            Some(Frame::Cancel(_)) => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: "write cancelled by client".to_owned(),
                });
            }
            Some(other) => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: format!("unexpected frame {:?} during write upload", other.tag()),
                });
            }
            None => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: "peer disconnected before StdinEof; temp file discarded".to_owned(),
                });
            }
        }
    }

    let actual_sha = hasher.finalize_hex();
    verify_upload_integrity(
        upload_size,
        expected_upload_sha.as_deref(),
        total,
        &actual_sha,
    )?;

    temp.sync_data_and_close()?;
    verify_commit_concurrency(
        &target,
        expected.as_deref(),
        create_only,
        initial_snapshot.as_ref(),
    )?;
    temp.commit(&target)?;

    let mtime_ms = fs::metadata(&target)
        .ok()
        .and_then(|m| metadata_mtime_ms(&m));
    Ok(FileOpResponse::Write(FileWriteResult {
        path: target.display().to_string(),
        created: initial_snapshot.is_none(),
        previous_sha256: initial_snapshot.map(|s| s.sha256),
        sha256: actual_sha,
        size: total,
        mtime_ms,
    }))
}

async fn serve_remote_stage_attachment<R: AsyncRead + Unpin>(
    raw_filename: &str,
    max_bytes: u64,
    upload_size: Option<u64>,
    upload_sha256: Option<&str>,
    staging_dir_override: Option<&Path>,
    reader: &mut R,
) -> Result<StagedAttachment, FileWorkflowError> {
    if max_bytes == 0 {
        return Err(FileWorkflowError::InvalidInput {
            reason: "--max-bytes must be greater than 0".to_owned(),
        });
    }
    let sanitized = sanitize_attachment_filename(raw_filename)?;
    let expected_upload_sha = match upload_sha256 {
        Some(hex) => Some(validate_expected_sha256(hex)?),
        None => None,
    };

    if let Some(declared) = upload_size
        && declared > max_bytes
    {
        return Err(FileWorkflowError::AttachmentTooLarge {
            size: declared,
            max_bytes,
        });
    }

    let staging_dir = resolve_attachment_staging_dir(staging_dir_override)?;
    ensure_private_staging_dir(&staging_dir)?;

    let mut temp = AtomicTempFile::create_in(&staging_dir, 0o600)?;
    let mut hasher = Sha256Hasher::new();
    let mut total: u64 = 0;

    loop {
        match read_frame(reader).await? {
            Some(Frame::StdinChunk(bytes)) => {
                total = total.saturating_add(bytes.len() as u64);
                if total > max_bytes {
                    return Err(FileWorkflowError::AttachmentTooLarge {
                        size: total,
                        max_bytes,
                    });
                }
                temp.write_all(&bytes)?;
                hasher.update(&bytes);
            }
            Some(Frame::StdinEof) => break,
            Some(Frame::Cancel(_)) => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: "attachment staging cancelled by client".to_owned(),
                });
            }
            Some(other) => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: format!(
                        "unexpected frame {:?} during attachment staging",
                        other.tag()
                    ),
                });
            }
            None => {
                return Err(FileWorkflowError::TransferInterrupted {
                    reason: "peer disconnected before StdinEof; staged temp file discarded"
                        .to_owned(),
                });
            }
        }
    }

    let actual_sha = hasher.finalize_hex();
    verify_upload_integrity(
        upload_size,
        expected_upload_sha.as_deref(),
        total,
        &actual_sha,
    )?;

    let dest = next_staged_attachment_path(&staging_dir, &sanitized);
    temp.commit(&dest)?;
    let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o600));

    let path_str = dest.display().to_string();
    Ok(StagedAttachment {
        shell_escaped_path: shell_escape_path(&dest),
        path: path_str,
        filename: sanitized,
        size: total,
        sha256: actual_sha,
        staging_dir: staging_dir.display().to_string(),
    })
}

fn verify_upload_integrity(
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    actual_size: u64,
    actual_sha256: &str,
) -> Result<(), FileWorkflowError> {
    if let Some(exp_size) = expected_size
        && exp_size != actual_size
    {
        return Err(FileWorkflowError::TransferInterrupted {
            reason: format!(
                "transfer size mismatch: expected {exp_size} bytes, received {actual_size} bytes"
            ),
        });
    }
    if let Some(exp_sha) = expected_sha256
        && exp_sha != actual_sha256
    {
        return Err(FileWorkflowError::ChecksumMismatch {
            expected: exp_sha.to_owned(),
            actual: actual_sha256.to_owned(),
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Remote Stdio Transport Client Protocol Driver
// ---------------------------------------------------------------------------

/// Verifies that the remote transport endpoint supports file workflow frames (protocol >= `1.1.0`).
pub fn check_remote_supports_file_ops(
    remote_protocol_version: &str,
) -> Result<(), FileWorkflowError> {
    let Some((major, minor, _)) = parse_semver_triple(remote_protocol_version) else {
        return Err(FileWorkflowError::Transport(
            TransportError::ProtocolError {
                message: format!(
                    "invalid remote transport protocol version {remote_protocol_version:?}"
                ),
            },
        ));
    };
    if major != 1 || minor < 1 {
        return Err(FileWorkflowError::Transport(
            TransportError::VersionMismatch {
                local: crate::transport::TRANSPORT_PROTOCOL_VERSION.to_owned(),
                remote: remote_protocol_version.to_owned(),
                message: format!(
                    "remote transport protocol {remote_protocol_version} does not support cross-machine file workflows (requires >= 1.1.0; upgrade remote `wells`)"
                ),
            },
        ));
    }
    Ok(())
}

/// Executes a single [`FileOpRequest`] over already-handshaked transport `(reader, writer)` streams.
pub(crate) async fn execute_client_file_op<R, W, SIn, SOut>(
    mut transport_reader: R,
    mut transport_writer: W,
    request: FileOpRequest,
    upload: Option<SIn>,
    mut download: SOut,
    timeout: Option<Duration>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<(FileOpResponse, bool), FileWorkflowError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
    SIn: AsyncRead + Unpin + Send + 'static,
    SOut: AsyncWrite + Unpin,
{
    if *cancel_rx.borrow() {
        return Err(FileWorkflowError::TransferInterrupted {
            reason: "operation cancelled before start".to_owned(),
        });
    }

    write_frame(&mut transport_writer, &Frame::FileOpStart(request)).await?;
    transport_writer
        .flush()
        .await
        .map_err(|err| TransportError::Disconnected {
            message: format!("failed to flush FileOpStart: {err}"),
        })?;

    // Outbound writer task handles StdinChunk / StdinEof / Cancel concurrently so server early
    // errors (e.g. SourceChanged, AttachmentTooLarge) never deadlock large uploads.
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

    let upload_task = tokio::spawn(async move {
        if let Some(mut src) = upload {
            let mut buf = vec![0u8; DEFAULT_STREAM_CHUNK_BYTES];
            loop {
                match src.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(Frame::StdinChunk(buf[..n].to_vec())).await.is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        // Stream read error on client side: deliberately DO NOT send StdinEof so
                        // remote discards its temp file immediately!
                        let _ = tx
                            .send(Frame::Cancel(CancelRequest {
                                grace_ms: Some(DEFAULT_CANCEL_GRACE_MS),
                            }))
                            .await;
                        return;
                    }
                }
            }
            let _ = tx.send(Frame::StdinEof).await;
        }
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

    let mut force_kill = false;
    let result: Result<FileOpResponse, FileWorkflowError>;

    loop {
        tokio::select! {
            frame_res = read_frame(&mut transport_reader) => {
                match frame_res {
                    Ok(Some(Frame::StdoutChunk(bytes))) => {
                        download
                            .write_all(&bytes)
                            .await
                            .map_err(|err| FileWorkflowError::Io {
                                path: None,
                                message: err.to_string(),
                            })?;
                    }
                    Ok(Some(Frame::FileOpResult(FileOpResponse::Error(remote_err)))) => {
                        result = Err(FileWorkflowError::from(remote_err));
                        break;
                    }
                    Ok(Some(Frame::FileOpResult(resp))) => {
                        result = Ok(resp);
                        break;
                    }
                    Ok(Some(Frame::Error(remote_err))) => {
                        result = Err(FileWorkflowError::Transport(TransportError::RemoteError {
                            code: remote_err.code,
                            message: remote_err.message,
                        }));
                        break;
                    }
                    Ok(Some(other)) => {
                        force_kill = true;
                        result = Err(FileWorkflowError::Transport(TransportError::ProtocolError {
                            message: format!(
                                "unexpected frame {:?} during file operation",
                                other.tag()
                            ),
                        }));
                        break;
                    }
                    Ok(None) => {
                        force_kill = true;
                        result = Err(FileWorkflowError::Transport(TransportError::Disconnected {
                            message: "remote transport closed before FileOpResult".to_owned(),
                        }));
                        break;
                    }
                    Err(err) => {
                        force_kill = true;
                        result = Err(FileWorkflowError::Transport(err));
                        break;
                    }
                }
            }
            _ = &mut deadline_fut => {
                force_kill = true;
                result = Err(FileWorkflowError::TransferInterrupted {
                    reason: format!(
                        "file operation timed out after {}ms",
                        timeout.unwrap_or_default().as_millis()
                    ),
                });
                break;
            }
            _ = &mut cancel_fut => {
                force_kill = true;
                result = Err(FileWorkflowError::TransferInterrupted {
                    reason: "file operation cancelled".to_owned(),
                });
                break;
            }
        }
    }

    upload_task.abort();
    let _ = upload_task.await;
    let _ = tokio::time::timeout(Duration::from_millis(300), writer_task).await;
    let _ = download.flush().await;

    result.map(|resp| (resp, force_kill))
}

// ---------------------------------------------------------------------------
// Unit Tests (Dense, Low-Cost Pure Logic & In-Memory Protocol Tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::io;

    use crate::statefile::test_support::TempDir;
    use crate::transport::{
        StdioTransportClient, TRANSPORT_PROTOCOL_VERSION, serve_stdio_transport,
    };

    use super::*;

    fn list_dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn count_temp_files(dir: &Path) -> usize {
        fs::read_dir(dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| is_wells_temp_file(&e.path()))
            .count()
    }

    // ---- Path Validation ----

    #[test]
    fn validate_file_path_accepts_explicit_absolute_and_cwd_resolved_paths() {
        assert_eq!(
            validate_file_path("/tmp/project/main.rs", None).expect("abs path"),
            PathBuf::from("/tmp/project/main.rs")
        );
        assert_eq!(
            validate_file_path("src/lib.rs", Some(Path::new("/tmp/project")))
                .expect("relative with cwd"),
            PathBuf::from("/tmp/project/src/lib.rs")
        );
        assert_eq!(
            validate_file_path("/tmp/dir with spaces/file (1).txt", None).expect("spaces"),
            PathBuf::from("/tmp/dir with spaces/file (1).txt")
        );
    }

    #[test]
    fn validate_file_path_rejects_ambiguous_invalid_and_traversal_inputs() {
        let bad_no_cwd = [
            "",
            "   ",
            "\t\n",
            "relative.txt",
            "sub/file.txt",
            ".",
            "..",
            "/",
            "/tmp/",
            "/tmp/sub/",
            "/tmp/.",
            "/tmp/..",
            "/tmp/a/../b",
            "/tmp/./b",
            "~",
            "~/secret.txt",
            "~alice/secret.txt",
            "/tmp/bad\0name",
            "/tmp/bad\nname",
            "/tmp/bad\rname",
        ];
        for raw in bad_no_cwd {
            let err = validate_file_path(raw, None).expect_err(&format!("must reject {raw:?}"));
            assert!(
                matches!(err, FileWorkflowError::AmbiguousPath { .. }),
                "expected AmbiguousPath for {raw:?}, got {err:?}"
            );
        }

        // Relative traversal rejected even with valid --cwd
        for raw in [
            "../escape.txt",
            "a/../../escape.txt",
            "./dot.txt",
            ".",
            "..",
        ] {
            let err = validate_file_path(raw, Some(Path::new("/tmp/work")))
                .expect_err(&format!("must reject {raw:?} with cwd"));
            assert!(matches!(err, FileWorkflowError::AmbiguousPath { .. }));
        }

        // Invalid --cwd rejected
        for bad_cwd in ["relative/cwd", "/tmp/../etc", "~/home", ""] {
            let err = validate_file_path("ok.txt", Some(Path::new(bad_cwd)))
                .expect_err(&format!("must reject cwd {bad_cwd:?}"));
            assert!(matches!(err, FileWorkflowError::AmbiguousPath { .. }));
        }
    }

    #[test]
    fn validate_expected_sha256_normalizes_and_rejects_malformed() {
        let upper = "A".repeat(64);
        assert_eq!(
            validate_expected_sha256(&format!("  {upper}  ")).expect("valid hex"),
            "a".repeat(64)
        );
        for bad in ["", "abc", &"z".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
            assert!(matches!(
                validate_expected_sha256(bad),
                Err(FileWorkflowError::InvalidInput { .. })
            ));
        }
    }

    // ---- Attachment Sanitization & Shell Escape ----

    #[test]
    fn sanitize_attachment_filename_strips_unsafe_chars_and_rejects_traversal() {
        assert_eq!(
            sanitize_attachment_filename("screenshot 2026 (1).png").expect("spaces"),
            "screenshot_2026_1_.png"
        );
        assert_eq!(
            sanitize_attachment_filename("...leading-dots.jpg").expect("leading dots"),
            "leading-dots.jpg"
        );
        assert_eq!(
            sanitize_attachment_filename("-flag-like.txt").expect("leading dash"),
            "flag-like.txt"
        );

        // Long filename preserves extension and respects max length.
        let long_name = format!("{}.png", "a".repeat(200));
        let sanitized = sanitize_attachment_filename(&long_name).expect("long");
        assert!(sanitized.len() <= MAX_ATTACHMENT_FILENAME_LEN);
        assert!(sanitized.ends_with(".png"));

        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../evil.png",
            "dir/file.png",
            "dir\\file.png",
            "bad\0.png",
            "bad\n.png",
            "...",
            "---",
        ] {
            let err = sanitize_attachment_filename(bad).expect_err(&format!("must reject {bad:?}"));
            assert!(
                matches!(err, FileWorkflowError::AmbiguousPath { .. }),
                "got {err:?} for {bad:?}"
            );
        }
    }

    #[test]
    fn shell_escape_handles_plain_special_and_control_chars() {
        assert_eq!(shell_escape_str("/tmp/report_01.png"), "/tmp/report_01.png");
        assert_eq!(shell_escape_str(""), "''");
        assert_eq!(
            shell_escape_str("/tmp/my doc/it's $HOME.png"),
            "'/tmp/my doc/it'\\''s $HOME.png'"
        );
        assert_eq!(shell_escape_str("-leading.txt"), "'-leading.txt'");
        let ctrl = shell_escape_str("/tmp/a\nb.txt");
        assert_eq!(ctrl, "$'/tmp/a\\nb.txt'");
    }

    // ---- Exact Replace & Diff Preview ----

    #[test]
    fn exact_replace_handles_single_zero_ambiguous_all_empty_and_diff() {
        // Single match succeeds with concise diff preview.
        let src = "line 1\nalpha = 1\nline 3\n";
        let out = apply_exact_replace("/tmp/cfg.toml", src, "alpha = 1", "alpha = 2", false)
            .expect("single replace");
        assert_eq!(out.replacements, 1);
        assert_eq!(out.updated_content, "line 1\nalpha = 2\nline 3\n");
        assert_eq!(out.preview.replacements, Some(1));
        assert!(!out.preview.unchanged);
        let diff = out.preview.diff.as_deref().expect("diff");
        assert!(diff.contains("-alpha = 1"), "diff={diff}");
        assert!(diff.contains("+alpha = 2"), "diff={diff}");

        // 0 matches -> TargetNotFound
        assert!(matches!(
            apply_exact_replace("/tmp/cfg.toml", src, "missing", "x", false),
            Err(FileWorkflowError::TargetNotFound { .. })
        ));

        // Multiple matches without --all -> AmbiguousMatch
        let dup = "foo\nbar\nfoo\nbaz\nfoo\n";
        match apply_exact_replace("/tmp/dup.txt", dup, "foo", "qux", false) {
            Err(FileWorkflowError::AmbiguousMatch { count, .. }) => assert_eq!(count, 3),
            other => panic!("expected AmbiguousMatch(3), got {other:?}"),
        }

        // Multiple matches with --all -> replaces all 3
        let all = apply_exact_replace("/tmp/dup.txt", dup, "foo", "qux", true).expect("all");
        assert_eq!(all.replacements, 3);
        assert_eq!(all.updated_content, "qux\nbar\nqux\nbaz\nqux\n");

        // Empty --old -> InvalidInput
        assert!(matches!(
            apply_exact_replace("/tmp/cfg.toml", src, "", "x", false),
            Err(FileWorkflowError::InvalidInput { .. })
        ));
    }

    // ---- Optimistic Concurrency & Atomic Temp Cleanup ----

    #[test]
    fn optimistic_concurrency_and_create_only_guards() {
        let tmp = TempDir::new("files-cc");
        let file = tmp.path().join("note.txt");
        let path_str = file.to_str().unwrap();

        // Create initial file
        let first = match local_write_file_bytes(
            path_str,
            None,
            b"v1\n",
            &WriteOptions {
                create_only: true,
                ..Default::default()
            },
            false,
        )
        .expect("create v1")
        {
            WriteOrPreview::Written(w) => w,
            other => panic!("expected Written, got {other:?}"),
        };
        assert!(first.created);
        assert_eq!(first.sha256, sha256_hex(b"v1\n"));

        // --create-only fails when file exists
        assert!(matches!(
            local_write_file_bytes(
                path_str,
                None,
                b"v2\n",
                &WriteOptions {
                    create_only: true,
                    ..Default::default()
                },
                false,
            ),
            Err(FileWorkflowError::TargetAlreadyExists { .. })
        ));
        assert_eq!(fs::read(&file).unwrap(), b"v1\n");

        // Matching expected_sha256 succeeds
        let second = match local_write_file_bytes(
            path_str,
            None,
            b"v2\n",
            &WriteOptions {
                expected_sha256: Some(first.sha256.clone()),
                ..Default::default()
            },
            false,
        )
        .expect("update v2")
        {
            WriteOrPreview::Written(w) => w,
            other => panic!("expected Written, got {other:?}"),
        };
        assert!(!second.created);
        assert_eq!(
            second.previous_sha256.as_deref(),
            Some(first.sha256.as_str())
        );
        assert_eq!(fs::read(&file).unwrap(), b"v2\n");

        // Stale expected_sha256 aborts with SourceChanged and leaves file intact + 0 temp files
        match local_write_file_bytes(
            path_str,
            None,
            b"v3\n",
            &WriteOptions {
                expected_sha256: Some(first.sha256.clone()),
                ..Default::default()
            },
            false,
        ) {
            Err(FileWorkflowError::SourceChanged {
                expected, actual, ..
            }) => {
                assert_eq!(expected, first.sha256);
                assert_eq!(actual.as_deref(), Some(second.sha256.as_str()));
            }
            other => panic!("expected SourceChanged, got {other:?}"),
        }
        assert_eq!(fs::read(&file).unwrap(), b"v2\n");
        assert_eq!(count_temp_files(tmp.path()), 0);
    }

    #[test]
    fn failed_write_and_interrupted_reader_leave_zero_half_files_and_target_intact() {
        struct FailingReader {
            emitted: bool,
        }
        impl Read for FailingReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.emitted {
                    self.emitted = true;
                    let partial = b"partial-corrupted-payload";
                    buf[..partial.len()].copy_from_slice(partial);
                    Ok(partial.len())
                } else {
                    Err(io::Error::new(
                        ErrorKind::BrokenPipe,
                        "simulated mid-stream read failure",
                    ))
                }
            }
        }

        let tmp = TempDir::new("files-fail");
        let file = tmp.path().join("important.bin");
        fs::write(&file, b"original-intact").unwrap();

        let err = local_write_file_from_reader(
            file.to_str().unwrap(),
            None,
            FailingReader { emitted: false },
            &WriteOptions::default(),
            false,
        )
        .expect_err("mid-stream failure must error");
        assert!(matches!(err, FileWorkflowError::TransferInterrupted { .. }));
        assert_eq!(fs::read(&file).unwrap(), b"original-intact");
        assert_eq!(count_temp_files(tmp.path()), 0);
        assert_eq!(list_dir_names(tmp.path()), vec!["important.bin".to_owned()]);

        // Writing onto a directory fails cleanly with 0 temp files.
        let dir_target = tmp.path().join("occupied_dir");
        fs::create_dir_all(dir_target.join("child")).unwrap();
        let dir_err = local_write_file_bytes(
            dir_target.to_str().unwrap(),
            None,
            b"nope",
            &WriteOptions::default(),
            false,
        )
        .expect_err("write onto directory must fail");
        assert!(matches!(dir_err, FileWorkflowError::IsDirectory { .. }));
        assert_eq!(count_temp_files(tmp.path()), 0);
    }

    #[test]
    fn stage_attachment_enforces_size_cap_permissions_and_cleans_temp_on_overflow() {
        let tmp = TempDir::new("files-attach");
        let staging = tmp.path().join("attachments");

        // Valid attachment succeeds with 0700 dir and 0600 file.
        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let staged = local_stage_attachment_from_reader(
            "My Screenshot (1).png",
            std::io::Cursor::new(png_bytes),
            1024,
            Some(&staging),
        )
        .expect("stage valid attachment");
        assert_eq!(staged.size, png_bytes.len() as u64);
        assert_eq!(staged.sha256, sha256_hex(png_bytes));
        assert!(staged.filename.ends_with(".png"));
        let staged_path = PathBuf::from(&staged.path);
        assert_eq!(fs::read(&staged_path).unwrap(), png_bytes);
        let dir_mode = fs::metadata(&staging).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&staged_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        assert_eq!(count_temp_files(&staging), 0);

        // Oversized attachment is rejected and leaves zero temp files!
        let oversized = vec![0xABu8; 2048];
        let err = local_stage_attachment_from_reader(
            "huge.bin",
            std::io::Cursor::new(&oversized),
            1024,
            Some(&staging),
        )
        .expect_err("oversized must fail");
        assert!(matches!(
            err,
            FileWorkflowError::AttachmentTooLarge {
                max_bytes: 1024,
                ..
            }
        ));
        assert_eq!(count_temp_files(&staging), 0);
        // Only the previously succeeded file exists.
        assert_eq!(list_dir_names(&staging).len(), 1);
    }

    // ---- In-Memory Framed Transport Protocol Tests (`tokio::io::duplex`) ----

    #[tokio::test]
    async fn duplex_transport_file_workflow_roundtrip_and_interrupted_upload_cleanup() {
        let tmp = TempDir::new("files-duplex");
        let target = tmp.path().join("remote.txt");
        let target_str = target.to_str().unwrap().to_owned();

        // 1. Remote write over duplex
        {
            let (c_read, s_write) = tokio::io::duplex(64 * 1024);
            let (s_read, c_write) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move { serve_stdio_transport(s_read, s_write).await });

            let client =
                StdioTransportClient::connect_streams(c_read, c_write, Duration::from_secs(5))
                    .await
                    .expect("handshake");
            assert_eq!(
                client.remote_hello().protocol_version,
                TRANSPORT_PROTOCOL_VERSION
            );

            let body = b"hello remote\nline two\n".to_vec();
            let (_tx, cancel_rx) = watch::channel(false);
            let resp = client
                .file_op(
                    FileOpRequest::Write {
                        path: target_str.clone(),
                        cwd: None,
                        expected_sha256: None,
                        create_only: true,
                        create_parents: false,
                        require_overwrite_guard: false,
                        preview: false,
                        upload_size: Some(body.len() as u64),
                        upload_sha256: Some(sha256_hex(&body)),
                    },
                    Some(std::io::Cursor::new(body.clone())),
                    tokio::io::sink(),
                    Some(Duration::from_secs(5)),
                    cancel_rx,
                )
                .await
                .expect("remote write");
            match resp {
                FileOpResponse::Write(w) => {
                    assert!(w.created);
                    assert_eq!(w.sha256, sha256_hex(&body));
                }
                other => panic!("expected Write, got {other:?}"),
            }
            server.await.unwrap().expect("server ok");
        }

        // 2. Simulate interrupted upload (client drops connection mid-transfer WITHOUT StdinEof)
        //    -> original file stays intact AND 0 `.wells-tmp-*` files remain!
        {
            let (c_read, s_write) = tokio::io::duplex(64 * 1024);
            let (s_read, mut c_write) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move { serve_stdio_transport(s_read, s_write).await });

            // Manual handshake + FileOpStart + partial chunk + abrupt close (no StdinEof)
            let hello = crate::transport::TransportHello {
                protocol_version: TRANSPORT_PROTOCOL_VERSION.to_owned(),
                binary_version: crate::BINARY_VERSION.to_owned(),
            };
            write_frame(&mut c_write, &Frame::Hello(hello))
                .await
                .unwrap();
            c_write.flush().await.unwrap();
            let mut c_read = c_read;
            let _ack = read_frame(&mut c_read).await.unwrap().expect("HelloAck");

            write_frame(
                &mut c_write,
                &Frame::FileOpStart(FileOpRequest::Write {
                    path: target_str.clone(),
                    cwd: None,
                    expected_sha256: None,
                    create_only: false,
                    create_parents: false,
                    require_overwrite_guard: false,
                    preview: false,
                    upload_size: Some(1000),
                    upload_sha256: None,
                }),
            )
            .await
            .unwrap();
            write_frame(&mut c_write, &Frame::StdinChunk(b"half-written".to_vec()))
                .await
                .unwrap();
            c_write.flush().await.unwrap();
            // Drop client writer abruptly without StdinEof!
            drop(c_write);
            let _ = server.await;
            drop(c_read);

            assert_eq!(fs::read(&target).unwrap(), b"hello remote\nline two\n");
            assert_eq!(count_temp_files(tmp.path()), 0);
        }
    }

    #[test]
    fn remote_protocol_minor_version_and_preview_edge_cases() {
        assert!(check_remote_supports_file_ops("1.1.0").is_ok());
        assert!(check_remote_supports_file_ops("1.2.5").is_ok());
        assert!(matches!(
            check_remote_supports_file_ops("1.0.0"),
            Err(FileWorkflowError::Transport(
                TransportError::VersionMismatch { .. }
            ))
        ));
        assert!(matches!(
            check_remote_supports_file_ops("2.0.0"),
            Err(FileWorkflowError::Transport(
                TransportError::VersionMismatch { .. }
            ))
        ));
        assert!(matches!(
            check_remote_supports_file_ops("invalid"),
            Err(FileWorkflowError::Transport(
                TransportError::ProtocolError { .. }
            ))
        ));

        // Binary preview reports is_binary=true and diff=None while keeping exact SHA-256.
        let bin = [0x00u8, 0xff, 0xfe, 0x89, b'P', b'N', b'G'];
        let preview = build_overwrite_preview(
            "/tmp/a.bin",
            None,
            Some(&bin),
            sha256_hex(&bin),
            bin.len() as u64,
        );
        assert!(!preview.target_exists);
        assert!(preview.is_binary);
        assert!(preview.diff.is_none());
        assert_eq!(preview.bytes_delta, bin.len() as i64);

        // Unchanged UTF-8 preview sets unchanged=true and empty diff.
        let text = b"same\ncontent\n";
        let sha = sha256_hex(text);
        let unchanged = build_overwrite_preview(
            "/tmp/same.txt",
            Some((text, sha.clone(), text.len() as u64)),
            Some(text),
            sha,
            text.len() as u64,
        );
        assert!(unchanged.unchanged);
        assert_eq!(unchanged.bytes_delta, 0);
        assert_eq!(unchanged.diff.as_deref(), Some(""));

        // Long diff truncates cleanly at max_lines.
        let old_many: String = (0..100).map(|i| format!("old-{i}\n")).collect();
        let new_many: String = (0..100).map(|i| format!("new-{i}\n")).collect();
        let diff = generate_unified_diff(&old_many, &new_many, 15);
        assert_eq!(diff.lines().count(), 15);
        assert!(diff.contains("more diff lines truncated"));
    }

    #[test]
    fn local_replace_preview_and_invalid_utf8_and_frame_roundtrip() {
        let tmp = TempDir::new("files-replace");
        let text_file = tmp.path().join("doc.txt");
        fs::write(&text_file, "a\ntarget=old\nb\n").unwrap();

        // Preview does not mutate file on disk.
        let orig_sha = sha256_hex(b"a\ntarget=old\nb\n");
        let prev = local_replace_file(
            text_file.to_str().unwrap(),
            None,
            "target=old",
            "target=new",
            Some(&orig_sha),
            true,
            false,
        )
        .expect("replace preview");
        match prev {
            ReplaceOrPreview::Preview(p) => {
                assert_eq!(p.replacements, Some(1));
                assert!(p.diff.as_deref().unwrap_or("").contains("+target=new"));
            }
            other => panic!("expected Preview, got {other:?}"),
        }
        assert_eq!(fs::read(&text_file).unwrap(), b"a\ntarget=old\nb\n");
        assert_eq!(count_temp_files(tmp.path()), 0);

        // Non-UTF-8 file fails with InvalidUtf8.
        let bin_file = tmp.path().join("raw.bin");
        fs::write(&bin_file, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        assert!(matches!(
            local_replace_file(
                bin_file.to_str().unwrap(),
                None,
                "a",
                "b",
                None,
                false,
                false
            ),
            Err(FileWorkflowError::InvalidUtf8 { .. })
        ));

        // Frame encode/decode roundtrip for FileOpStart and FileOpResult.
        let req_frame = Frame::FileOpStart(FileOpRequest::Read {
            path: "/tmp/x.txt".to_owned(),
            cwd: None,
            offset: 4,
            limit: Some(128),
        });
        let wire = crate::transport::encode_frame(&req_frame).expect("encode FileOpStart");
        let (decoded, used) =
            crate::transport::decode_frame_from_slice(&wire).expect("decode FileOpStart");
        assert_eq!(used, wire.len());
        assert_eq!(decoded, req_frame);

        let err_resp = Frame::FileOpResult(FileOpResponse::Error(FileRemoteError::SourceChanged {
            path: "/tmp/x.txt".to_owned(),
            expected: "a".repeat(64),
            actual: Some("b".repeat(64)),
        }));
        let wire2 = crate::transport::encode_frame(&err_resp).expect("encode FileOpResult");
        let (decoded2, used2) =
            crate::transport::decode_frame_from_slice(&wire2).expect("decode FileOpResult");
        assert_eq!(used2, wire2.len());
        assert_eq!(decoded2, err_resp);
    }

    #[tokio::test]
    async fn duplex_remote_checksum_mismatch_and_streaming_attachment_oversize_leave_zero_temp_files()
     {
        let tmp = TempDir::new("files-duplex-err");
        let target = tmp.path().join("protected.bin");
        fs::write(&target, b"keep-me").unwrap();

        // 1. Upload with mismatched upload_sha256 -> ChecksumMismatch, original intact, 0 temp files.
        {
            let (c_read, s_write) = tokio::io::duplex(64 * 1024);
            let (s_read, c_write) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move { serve_stdio_transport(s_read, s_write).await });

            let client =
                StdioTransportClient::connect_streams(c_read, c_write, Duration::from_secs(5))
                    .await
                    .expect("handshake");

            let body = b"corrupted-in-flight".to_vec();
            let (_tx, cancel_rx) = watch::channel(false);
            let err = client
                .file_op(
                    FileOpRequest::Write {
                        path: target.to_str().unwrap().to_owned(),
                        cwd: None,
                        expected_sha256: None,
                        create_only: false,
                        create_parents: false,
                        require_overwrite_guard: false,
                        preview: false,
                        upload_size: Some(body.len() as u64),
                        upload_sha256: Some("0".repeat(64)),
                    },
                    Some(std::io::Cursor::new(body)),
                    tokio::io::sink(),
                    Some(Duration::from_secs(5)),
                    cancel_rx,
                )
                .await
                .expect_err("mismatched checksum must fail");
            assert!(matches!(err, FileWorkflowError::ChecksumMismatch { .. }));
            server.await.unwrap().expect("server ok");
            assert_eq!(fs::read(&target).unwrap(), b"keep-me");
            assert_eq!(count_temp_files(tmp.path()), 0);
        }

        // 2. Remote attachment stream exceeding max_bytes (even without upload_size hint) ->
        //    AttachmentTooLarge, 0 staged files, 0 temp files.
        {
            let staging = tmp.path().join("remote-attachments");
            let (c_read, s_write) = tokio::io::duplex(64 * 1024);
            let (s_read, c_write) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move { serve_stdio_transport(s_read, s_write).await });

            let client =
                StdioTransportClient::connect_streams(c_read, c_write, Duration::from_secs(5))
                    .await
                    .expect("handshake");

            let oversized = vec![0xCDu8; 4096];
            let (_tx, cancel_rx) = watch::channel(false);
            let err = client
                .file_op(
                    FileOpRequest::StageAttachment {
                        filename: "too-big.png".to_owned(),
                        max_bytes: 512,
                        upload_size: None,
                        upload_sha256: None,
                        staging_dir_override: Some(staging.to_str().unwrap().to_owned()),
                    },
                    Some(std::io::Cursor::new(oversized)),
                    tokio::io::sink(),
                    Some(Duration::from_secs(5)),
                    cancel_rx,
                )
                .await
                .expect_err("streaming oversize attachment must fail");
            assert!(matches!(
                err,
                FileWorkflowError::AttachmentTooLarge { max_bytes: 512, .. }
            ));
            let _ = server.await;
            assert_eq!(count_temp_files(&staging), 0);
            assert!(list_dir_names(&staging).is_empty());
        }
    }
}

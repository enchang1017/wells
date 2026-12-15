//! Clipboard image staging, POSIX shell-safe path escaping, remote target guards,
//! and preview/cancel state for F32 (圖片及檔案貼上).

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};
use wells_protocol::SessionInfo;

use crate::layout::PaneId;
use crate::terminal::encode_paste_for_mode;

/// Default maximum byte size accepted for clipboard image paste (16 MiB).
pub const MAX_PASTED_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Default time-to-live before previously staged clipboard images are swept as stale (6 hours).
pub const DEFAULT_STAGED_MEDIA_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// Subdirectory under the OS temp directory used for private staged clipboard images.
pub const STAGED_MEDIA_DIR_NAME: &str = "wells-media-paste";

/// Filename prefix applied to every staged clipboard image so cleanup never touches unrelated files.
pub const STAGED_MEDIA_FILE_PREFIX: &str = "wells-paste-";

static STAGED_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Image formats accepted from the system clipboard for temporary file staging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PastedImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
    Bmp,
    Tiff,
    Ico,
    Pnm,
}

impl PastedImageFormat {
    /// Safe lowercase file extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Svg => "svg",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Ico => "ico",
            Self::Pnm => "pnm",
        }
    }

    /// Short uppercase label shown in the preview card.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Gif => "GIF",
            Self::Svg => "SVG",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Ico => "ICO",
            Self::Pnm => "PNM",
        }
    }
}

impl From<ImageFormat> for PastedImageFormat {
    fn from(value: ImageFormat) -> Self {
        match value {
            ImageFormat::Png => Self::Png,
            ImageFormat::Jpeg => Self::Jpeg,
            ImageFormat::Webp => Self::Webp,
            ImageFormat::Gif => Self::Gif,
            ImageFormat::Svg => Self::Svg,
            ImageFormat::Bmp => Self::Bmp,
            ImageFormat::Tiff => Self::Tiff,
            ImageFormat::Ico => Self::Ico,
            ImageFormat::Pnm => Self::Pnm,
        }
    }
}

/// Structured errors returned when validating or staging a media/file paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaPasteError {
    /// No file paths or image bytes were supplied.
    EmptyPayload,
    /// Clipboard image exceeded the configured byte limit before any file was written.
    ImageTooLarge { bytes: usize, max_bytes: usize },
    /// The target pane has no active running session attached.
    NoTargetSession,
    /// The target session runs on a remote machine where local paths are not accessible.
    RemoteTargetUnsupported { machine: String },
    /// Filesystem failure while creating or writing staged media.
    Io { message: String },
}

impl fmt::Display for MediaPasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPayload => write!(f, "No files or image data available to paste"),
            Self::ImageTooLarge { bytes, max_bytes } => write!(
                f,
                "Clipboard image is too large ({} exceeds {} limit)",
                format_byte_size(*bytes as u64),
                format_byte_size(*max_bytes as u64)
            ),
            Self::NoTargetSession => write!(f, "No running terminal session attached to this pane"),
            Self::RemoteTargetUnsupported { machine } => write!(
                f,
                "Cannot paste local files or images into remote session ({machine}): local paths do not exist on the remote host"
            ),
            Self::Io { message } => write!(f, "Failed to stage pasted media: {message}"),
        }
    }
}

impl std::error::Error for MediaPasteError {}

/// Normalized clipboard payload extracted in priority order (files -> image -> text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    /// One or more file paths copied from Finder or another app.
    Files(Vec<PathBuf>),
    /// Raw image bytes copied to the clipboard.
    Image {
        format: PastedImageFormat,
        bytes: Vec<u8>,
    },
    /// Plain text content.
    Text(String),
    /// Empty or unrecognized clipboard contents.
    Empty,
}

/// Extracts the highest-fidelity payload from a GPUI [`ClipboardItem`].
///
/// Priority:
/// 1. `ClipboardEntry::ExternalPaths` (macOS Finder also attaches a fallback plain-text string,
///    so file paths must win over the fallback text when pasting into a terminal).
/// 2. `ClipboardEntry::Image`
/// 3. `ClipboardEntry::String`
pub fn extract_clipboard_payload(item: &ClipboardItem) -> ClipboardPayload {
    let mut files = Vec::new();
    for entry in item.entries() {
        if let ClipboardEntry::ExternalPaths(ext) = entry {
            for path in ext.paths() {
                if !path.as_os_str().is_empty() {
                    files.push(path.clone());
                }
            }
        }
    }
    if !files.is_empty() {
        return ClipboardPayload::Files(files);
    }

    for entry in item.entries() {
        if let ClipboardEntry::Image(img) = entry {
            return ClipboardPayload::Image {
                format: PastedImageFormat::from(img.format),
                bytes: img.bytes.clone(),
            };
        }
    }

    let mut text = String::new();
    for entry in item.entries() {
        if let ClipboardEntry::String(s) = entry {
            text.push_str(s.text());
        }
    }
    if !text.is_empty() {
        return ClipboardPayload::Text(text);
    }

    ClipboardPayload::Empty
}

/// Formats a byte count into a concise human-readable string (`B`, `KB`, `MB`, `GB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Escapes a path string for safe POSIX shell pasting.
///
/// - Simple ASCII paths consisting solely of `[A-Za-z0-9/._:@-]` without a leading `-` are
///   emitted unquoted.
/// - Paths containing ASCII control characters (newlines, carriage returns, tabs, ESC, etc.)
///   use single-line ANSI-C quoting (`$'...'`, standardized in POSIX.1-2024 and supported by
///   macOS `zsh`/`bash`) so pasting into an interactive PTY never sends raw `\r`/`\n` or
///   breaks bracketed paste.
/// - All other paths (spaces, quotes, `$`, backticks, glob chars `* ? [ ]`, parentheses,
///   leading `-`, Unicode/CJK/Emoji, empty strings) are safely wrapped in POSIX single quotes
///   (`'...'`) with embedded `'` encoded as `'\''`.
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

/// Formats one or more paths into a single space-separated, POSIX shell-escaped string.
pub fn format_paths_for_terminal(paths: &[PathBuf]) -> Result<String, MediaPasteError> {
    if paths.is_empty() {
        return Err(MediaPasteError::EmptyPayload);
    }
    let escaped: Vec<String> = paths.iter().map(|p| shell_escape_path(p)).collect();
    Ok(escaped.join(" "))
}

/// Formats and encodes paths for PTY delivery, honoring xterm bracketed paste mode (`?2004h`).
pub fn encode_paths_for_pty(
    paths: &[PathBuf],
    bracketed_paste: bool,
) -> Result<Vec<u8>, MediaPasteError> {
    let formatted = format_paths_for_terminal(paths)?;
    Ok(encode_paste_for_mode(&formatted, bracketed_paste))
}

/// Best-effort image dimensions `(width, height)` parser for common raster formats (PNG, GIF, JPEG).
pub fn detect_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature + 4-byte len + "IHDR" + 4-byte width + 4-byte height.
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }

    // GIF87a / GIF89a: 6-byte header + 2-byte LE width + 2-byte LE height.
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }

    // JPEG: SOI (0xFF 0xD8), then scan segments for SOF0/SOF1/SOF2 (0xC0..=0xC2).
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xFF {
                break;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            // Standalone markers without length.
            if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC2) && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            i += seg_len;
        }
    }

    None
}

/// Metadata for a clipboard image staged on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedMediaFile {
    pub path: PathBuf,
    pub byte_size: usize,
    pub format: PastedImageFormat,
    pub dimensions: Option<(u32, u32)>,
}

/// Returns the default private temp directory for staged clipboard images.
pub fn default_staged_media_dir() -> PathBuf {
    std::env::temp_dir().join(STAGED_MEDIA_DIR_NAME)
}

/// Stages clipboard image bytes into the default private temp directory using [`MAX_PASTED_IMAGE_BYTES`].
pub fn stage_clipboard_image(
    bytes: &[u8],
    format: PastedImageFormat,
) -> Result<StagedMediaFile, MediaPasteError> {
    stage_clipboard_image_in(
        &default_staged_media_dir(),
        bytes,
        format,
        MAX_PASTED_IMAGE_BYTES,
    )
}

/// Stages clipboard image bytes into `dir` with an explicit `max_bytes` guard.
///
/// Rejects empty or oversized payloads *before* creating directories or files, sets `0o700`
/// permissions on `dir` and `0o600` on the staged file (Unix), and removes any partial file if
/// writing fails.
pub fn stage_clipboard_image_in(
    dir: &Path,
    bytes: &[u8],
    format: PastedImageFormat,
    max_bytes: usize,
) -> Result<StagedMediaFile, MediaPasteError> {
    if bytes.is_empty() {
        return Err(MediaPasteError::EmptyPayload);
    }
    if bytes.len() > max_bytes {
        return Err(MediaPasteError::ImageTooLarge {
            bytes: bytes.len(),
            max_bytes,
        });
    }

    fs::create_dir_all(dir).map_err(|err| MediaPasteError::Io {
        message: format!("create staging dir {}: {err}", dir.display()),
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
            MediaPasteError::Io {
                message: format!("chmod 0700 {}: {err}", dir.display()),
            }
        })?;
    }

    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = STAGED_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = format!(
        "{STAGED_MEDIA_FILE_PREFIX}{epoch_ms}-{pid}-{seq}.{}",
        format.extension()
    );
    let path = dir.join(file_name);

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let mut file = opts.open(&path).map_err(|err| MediaPasteError::Io {
        message: format!("create staged file {}: {err}", path.display()),
    })?;

    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        let _ = fs::remove_file(&path);
        return Err(MediaPasteError::Io {
            message: format!("write staged file {}: {err}", path.display()),
        });
    }

    Ok(StagedMediaFile {
        path,
        byte_size: bytes.len(),
        format,
        dimensions: detect_image_dimensions(bytes),
    })
}

/// Deletes staged media files inside `dir` whose modification time is at least `ttl` older than
/// the current system clock. Only files matching [`STAGED_MEDIA_FILE_PREFIX`] are eligible.
pub fn cleanup_staged_media(dir: &Path, ttl: Duration) -> usize {
    cleanup_staged_media_at(dir, ttl, SystemTime::now())
}

/// Deterministic version of [`cleanup_staged_media`] using an explicit `now` timestamp.
pub fn cleanup_staged_media_at(dir: &Path, ttl: Duration, now: SystemTime) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(STAGED_MEDIA_FILE_PREFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let expired = if ttl.is_zero() {
            true
        } else {
            meta.modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= ttl)
        };
        if expired && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Tracks staged clipboard image files created during the app lifecycle so they are removed on
/// cancel, explicit sweep, or clean shutdown/drop.
#[derive(Debug)]
pub struct StagedMediaTracker {
    base_dir: PathBuf,
    tracked: Vec<PathBuf>,
}

impl StagedMediaTracker {
    /// Creates a tracker rooted at `base_dir`.
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            tracked: Vec::new(),
        }
    }

    /// Creates a tracker rooted at the default per-user temp directory.
    pub fn default_system() -> Self {
        Self::new(default_staged_media_dir())
    }

    /// Returns the staging directory managed by this tracker.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Returns currently tracked staged file paths.
    pub fn tracked_paths(&self) -> &[PathBuf] {
        &self.tracked
    }

    /// Stages clipboard image bytes using [`MAX_PASTED_IMAGE_BYTES`] and records the file.
    pub fn stage_image(
        &mut self,
        bytes: &[u8],
        format: PastedImageFormat,
    ) -> Result<StagedMediaFile, MediaPasteError> {
        self.stage_image_with_limit(bytes, format, MAX_PASTED_IMAGE_BYTES)
    }

    /// Stages clipboard image bytes with an explicit `max_bytes` limit and records the file.
    pub fn stage_image_with_limit(
        &mut self,
        bytes: &[u8],
        format: PastedImageFormat,
        max_bytes: usize,
    ) -> Result<StagedMediaFile, MediaPasteError> {
        let staged = stage_clipboard_image_in(&self.base_dir, bytes, format, max_bytes)?;
        self.tracked.push(staged.path.clone());
        Ok(staged)
    }

    /// Immediately removes the specified staged files (for example when a preview is cancelled)
    /// and untracks them.
    pub fn remove_staged(&mut self, paths: &[PathBuf]) -> usize {
        let mut removed = 0;
        for path in paths {
            if fs::remove_file(path).is_ok() {
                removed += 1;
            }
            self.tracked.retain(|tracked| tracked != path);
        }
        removed
    }

    /// Sweeps expired files in `base_dir` older than `ttl`.
    pub fn cleanup_stale(&self, ttl: Duration) -> usize {
        cleanup_staged_media(&self.base_dir, ttl)
    }

    /// Deletes every file tracked by this instance and clears the list.
    pub fn cleanup_all_tracked(&mut self) -> usize {
        let mut removed = 0;
        for path in self.tracked.drain(..) {
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

impl Drop for StagedMediaTracker {
    fn drop(&mut self) {
        self.cleanup_all_tracked();
    }
}

/// Validated local terminal target for a media or file paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPasteTarget {
    pub pane_id: PaneId,
    pub session_id: String,
    pub display_label: String,
}

fn non_local_machine_alias(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("local")
        || trimmed.eq_ignore_ascii_case("localhost")
    {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Detects whether a session or its owning Space targets a remote machine.
///
/// Checks, in order:
/// 1. Owning [`crate::layout::WorkspaceSpace::machine`] alias.
/// 2. Session labels (`machine`, `remote_machine`, `wells.machine`, or `remote=true`).
/// 3. Federated `<machine>:<addr>` prefix on `session.address` or `session.id`.
pub fn detect_remote_machine(
    session: Option<&SessionInfo>,
    space_machine: Option<&str>,
) -> Option<String> {
    if let Some(alias) = space_machine.and_then(non_local_machine_alias) {
        return Some(alias);
    }

    let session = session?;
    for key in ["machine", "remote_machine", "wells.machine"] {
        if let Some(alias) = session
            .labels
            .get(key)
            .and_then(|v| non_local_machine_alias(v))
        {
            return Some(alias);
        }
    }
    if session
        .labels
        .get("remote")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
    {
        let host = session
            .labels
            .get("host")
            .and_then(|v| non_local_machine_alias(v))
            .unwrap_or_else(|| "remote".to_owned());
        return Some(host);
    }

    if let Some(addr) = session.address.as_deref()
        && let Some((prefix, rest)) = addr.split_once(':')
        && !rest.trim().is_empty()
        && let Some(alias) = non_local_machine_alias(prefix)
    {
        return Some(alias);
    }

    if let Some((prefix, rest)) = session.id.as_str().split_once(':')
        && !rest.trim().is_empty()
        && let Some(alias) = non_local_machine_alias(prefix)
    {
        return Some(alias);
    }

    None
}

/// Validates that `pane_id` can accept a local file or clipboard-image paste.
///
/// Remote Spaces and remote sessions are explicitly rejected with
/// [`MediaPasteError::RemoteTargetUnsupported`] so broken local `/Users/...` paths are never
/// silently pasted into a remote host.
pub fn check_media_paste_target(
    pane_id: PaneId,
    session: Option<&SessionInfo>,
    space_machine: Option<&str>,
) -> Result<MediaPasteTarget, MediaPasteError> {
    if let Some(machine) = detect_remote_machine(session, space_machine) {
        return Err(MediaPasteError::RemoteTargetUnsupported { machine });
    }

    let Some(session) = session else {
        return Err(MediaPasteError::NoTargetSession);
    };
    if session.process.is_exited() {
        return Err(MediaPasteError::NoTargetSession);
    }

    let display_label = match (session.address.as_deref(), session.name.as_deref()) {
        (Some(addr), Some(name)) if !addr.is_empty() && !name.is_empty() => {
            format!("{addr} · {name}")
        }
        (_, Some(name)) if !name.is_empty() => name.to_owned(),
        (Some(addr), _) if !addr.is_empty() => addr.to_owned(),
        _ => session.id.as_str().to_owned(),
    };

    Ok(MediaPasteTarget {
        pane_id,
        session_id: session.id.as_str().to_owned(),
        display_label,
    })
}

/// Origin of a staged [`PendingMediaPaste`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaPasteSource {
    /// Local files dropped onto a specific terminal pane via drag-and-drop.
    DroppedFiles,
    /// Local files copied to the system clipboard (`⌘V`).
    ClipboardFiles,
    /// Image bytes copied to the system clipboard and staged into a temporary file.
    ClipboardImage {
        format: PastedImageFormat,
        byte_size: usize,
        dimensions: Option<(u32, u32)>,
    },
}

/// Single file or staged image entry displayed in the paste preview card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPasteItem {
    pub path: PathBuf,
    pub display_name: String,
    pub byte_size: Option<u64>,
    pub is_dir: bool,
    pub staged_temp: bool,
}

impl MediaPasteItem {
    /// Builds an item from an existing or arbitrary local filesystem path.
    pub fn from_local_path(path: PathBuf) -> Self {
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let meta = fs::metadata(&path).ok();
        let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
        let byte_size = meta.as_ref().filter(|m| m.is_file()).map(fs::Metadata::len);
        Self {
            path,
            display_name,
            byte_size,
            is_dir,
            staged_temp: false,
        }
    }

    /// Builds an item from a newly staged clipboard image file.
    pub fn from_staged_image(staged: &StagedMediaFile) -> Self {
        let display_name = staged
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| staged.path.to_string_lossy().into_owned());
        Self {
            path: staged.path.clone(),
            display_name,
            byte_size: Some(staged.byte_size as u64),
            is_dir: false,
            staged_temp: true,
        }
    }
}

/// Pending media/file paste awaiting user confirmation or cancellation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMediaPaste {
    pub target: MediaPasteTarget,
    pub source: MediaPasteSource,
    pub items: Vec<MediaPasteItem>,
    pub escaped_payload: String,
}

impl PendingMediaPaste {
    /// Builds a pending preview from one or more local file paths.
    pub fn from_paths(
        target: MediaPasteTarget,
        paths: &[PathBuf],
        source: MediaPasteSource,
    ) -> Result<Self, MediaPasteError> {
        let escaped_payload = format_paths_for_terminal(paths)?;
        let items = paths
            .iter()
            .cloned()
            .map(MediaPasteItem::from_local_path)
            .collect();
        Ok(Self {
            target,
            source,
            items,
            escaped_payload,
        })
    }

    /// Builds a pending preview from a staged clipboard image.
    pub fn from_staged_image(
        target: MediaPasteTarget,
        staged: &StagedMediaFile,
    ) -> Result<Self, MediaPasteError> {
        let escaped_payload = format_paths_for_terminal(std::slice::from_ref(&staged.path))?;
        let item = MediaPasteItem::from_staged_image(staged);
        Ok(Self {
            target,
            source: MediaPasteSource::ClipboardImage {
                format: staged.format,
                byte_size: staged.byte_size,
                dimensions: staged.dimensions,
            },
            items: vec![item],
            escaped_payload,
        })
    }

    /// Returns temporary staged file paths that must be deleted immediately if cancelled.
    pub fn staged_temp_paths(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter(|item| item.staged_temp)
            .map(|item| item.path.clone())
            .collect()
    }

    /// Short pill badge for the preview header.
    pub fn source_badge(&self) -> &'static str {
        match self.source {
            MediaPasteSource::ClipboardImage { .. } => "IMAGE",
            MediaPasteSource::DroppedFiles => "DROP",
            MediaPasteSource::ClipboardFiles => "FILES",
        }
    }

    /// Compact summary headline shown in the preview card.
    pub fn summary_title(&self) -> String {
        match self.source {
            MediaPasteSource::ClipboardImage {
                format,
                byte_size,
                dimensions,
            } => {
                let size_str = format_byte_size(byte_size as u64);
                match dimensions {
                    Some((w, h)) => {
                        format!("Clipboard {} image · {size_str} ({w}×{h})", format.label())
                    }
                    None => format!("Clipboard {} image · {size_str}", format.label()),
                }
            }
            MediaPasteSource::DroppedFiles | MediaPasteSource::ClipboardFiles => {
                if self.items.len() == 1 {
                    "1 file ready to paste".to_owned()
                } else {
                    format!("{} files ready to paste", self.items.len())
                }
            }
        }
    }

    /// Compact single-line summary of item names and sizes for the preview card.
    pub fn item_list_summary(&self) -> String {
        const MAX_SHOWN: usize = 3;
        let mut parts = Vec::new();
        for item in self.items.iter().take(MAX_SHOWN) {
            let entry = if item.is_dir {
                format!("{}/", item.display_name)
            } else if let Some(size) = item.byte_size {
                format!("{} ({})", item.display_name, format_byte_size(size))
            } else {
                item.display_name.clone()
            };
            parts.push(entry);
        }
        if self.items.len() > MAX_SHOWN {
            parts.push(format!("+{} more", self.items.len() - MAX_SHOWN));
        }
        parts.join(", ")
    }

    /// Encodes the confirmed escaped payload for PTY stdin, respecting bracketed paste mode.
    pub fn encode_for_pty(&self, bracketed_paste: bool) -> Vec<u8> {
        encode_paste_for_mode(&self.escaped_payload, bracketed_paste)
    }

    /// Concise status banner message shown after confirming this paste.
    pub fn confirmed_status_message(&self) -> String {
        match self.source {
            MediaPasteSource::ClipboardImage { format, .. } => {
                format!("Pasted {} image path", format.label())
            }
            MediaPasteSource::DroppedFiles | MediaPasteSource::ClipboardFiles => {
                if self.items.len() == 1 {
                    "Pasted 1 file path".to_owned()
                } else {
                    format!("Pasted {} file paths", self.items.len())
                }
            }
        }
    }
}

/// Dismissible error/warning banner shown when a media paste cannot proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPasteNotice {
    pub pane_id: Option<PaneId>,
    pub error: MediaPasteError,
    pub title: String,
    pub detail: String,
}

impl MediaPasteNotice {
    /// Builds a user-facing banner notice from a [`MediaPasteError`].
    pub fn from_error(pane_id: Option<PaneId>, error: MediaPasteError) -> Self {
        let title = match &error {
            MediaPasteError::ImageTooLarge { .. } => "Image too large to paste".to_owned(),
            MediaPasteError::RemoteTargetUnsupported { machine } => {
                format!("Remote terminal ({machine}) — local paste unavailable")
            }
            MediaPasteError::NoTargetSession => "No active terminal session".to_owned(),
            MediaPasteError::EmptyPayload => "Nothing to paste".to_owned(),
            MediaPasteError::Io { .. } => "Failed to prepare media paste".to_owned(),
        };
        let detail = error.to_string();
        Self {
            pane_id,
            error,
            title,
            detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use gpui::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat};
    use wells_protocol::{
        AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo, SessionMeta,
    };

    use super::{
        ClipboardPayload, DEFAULT_STAGED_MEDIA_TTL, MAX_PASTED_IMAGE_BYTES, MediaPasteError,
        MediaPasteNotice, MediaPasteSource, PastedImageFormat, PendingMediaPaste,
        STAGED_MEDIA_FILE_PREFIX, StagedMediaTracker, check_media_paste_target,
        cleanup_staged_media_at, detect_image_dimensions, detect_remote_machine,
        encode_paths_for_pty, extract_clipboard_payload, format_byte_size,
        format_paths_for_terminal, shell_escape_path, shell_escape_str, stage_clipboard_image_in,
    };
    use crate::layout::PaneId;

    fn sample_session(id: &str, name: Option<&str>, address: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: address.map(str::to_owned),
            name: name.map(str::to_owned),
            labels: BTreeMap::new(),
            command: vec!["/bin/zsh".to_owned()],
            cwd: "/tmp".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1_000,
            process: ProcessState::Running { pid: 4242 },
            status: AgentStatus::default(),
            meta: SessionMeta::default(),
        }
    }

    fn minimal_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(32);
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "wells-media-unit-{tag}-{}-{nanos:x}",
            std::process::id()
        ))
    }

    #[test]
    fn shell_escape_handles_plain_and_special_paths() {
        // Simple safe paths remain unquoted.
        assert_eq!(shell_escape_str("/tmp/report_01.png"), "/tmp/report_01.png");
        assert_eq!(shell_escape_str("src/main.rs"), "src/main.rs");

        // Empty path is safely quoted.
        assert_eq!(shell_escape_str(""), "''");

        // Spaces, single quotes, double quotes, $, backticks.
        assert_eq!(
            shell_escape_str("/Users/dev/My Docs/it's \"quoted\" $HOME `id`.txt"),
            "'/Users/dev/My Docs/it'\\''s \"quoted\" $HOME `id`.txt'"
        );

        // Parentheses and glob metacharacters (* ? [ ]).
        assert_eq!(
            shell_escape_str("/tmp/build (v2)/a*[0-9]?.log"),
            "'/tmp/build (v2)/a*[0-9]?.log'"
        );

        // Leading dash is quoted so it is clearly delimited.
        assert_eq!(shell_escape_str("-leading-dash.txt"), "'-leading-dash.txt'");

        // Unicode / CJK / Emoji filenames.
        assert_eq!(
            shell_escape_str("/Users/測試/截圖 2026 🚀.png"),
            "'/Users/測試/截圖 2026 🚀.png'"
        );

        // Newlines, carriage returns, tabs, and ESC sequences use single-line ANSI-C $'...' quoting
        // so pasting into a PTY never triggers premature Enter or breaks bracketed paste.
        let weird = shell_escape_str("/tmp/line1\nline2\r\t\x1b[201~evil.txt");
        assert_eq!(weird, "$'/tmp/line1\\nline2\\r\\t\\x1b[201~evil.txt'");
        assert!(!weird.contains('\n'));
        assert!(!weird.contains('\r'));
        assert!(!weird.contains('\x1b'));
    }

    #[test]
    fn format_paths_and_bracketed_paste_encoding() {
        assert_eq!(
            format_paths_for_terminal(&[]),
            Err(MediaPasteError::EmptyPayload)
        );

        let paths = vec![
            PathBuf::from("/tmp/plain.png"),
            PathBuf::from("/tmp/two words/a'b.txt"),
            PathBuf::from("/tmp/中文.md"),
        ];
        let formatted = format_paths_for_terminal(&paths).expect("format paths");
        assert_eq!(
            formatted,
            "/tmp/plain.png '/tmp/two words/a'\\''b.txt' '/tmp/中文.md'"
        );

        // Bracketed paste off vs on.
        let plain_bytes = encode_paths_for_pty(&paths, false).expect("plain encode");
        assert_eq!(plain_bytes, formatted.as_bytes());

        let bracketed_bytes = encode_paths_for_pty(&paths, true).expect("bracketed encode");
        assert!(bracketed_bytes.starts_with(b"\x1b[200~"));
        assert!(bracketed_bytes.ends_with(b"\x1b[201~"));
        assert_eq!(
            &bracketed_bytes[6..bracketed_bytes.len() - 6],
            formatted.as_bytes()
        );
    }

    #[test]
    fn shell_escape_path_wraps_pathbuf() {
        let p = PathBuf::from("/tmp/dir with space/$var.png");
        assert_eq!(shell_escape_path(&p), "'/tmp/dir with space/$var.png'");
    }

    #[test]
    fn clipboard_image_staging_permissions_size_limit_and_cleanup() {
        let dir = unique_test_dir("staging");
        let _ = std::fs::remove_dir_all(&dir);

        // Empty image rejected without creating directory.
        assert_eq!(
            stage_clipboard_image_in(&dir, &[], PastedImageFormat::Png, 1024),
            Err(MediaPasteError::EmptyPayload)
        );
        assert!(!dir.exists(), "empty payload must not create staging dir");

        // Oversized image rejected without writing any file or directory.
        let oversized = vec![0xAB; 2048];
        assert_eq!(
            stage_clipboard_image_in(&dir, &oversized, PastedImageFormat::Png, 1024),
            Err(MediaPasteError::ImageTooLarge {
                bytes: 2048,
                max_bytes: 1024
            })
        );
        assert!(
            !dir.exists(),
            "oversized payload must not create partial files or directory"
        );

        // Valid PNG and JPEG staging via tracker.
        let mut tracker = StagedMediaTracker::new(dir.clone());
        let png = minimal_png_bytes(640, 480);
        let staged_png = tracker
            .stage_image(&png, PastedImageFormat::Png)
            .expect("stage valid png");
        assert!(staged_png.path.exists());
        assert_eq!(
            staged_png.path.extension().and_then(|e| e.to_str()),
            Some("png")
        );
        assert_eq!(staged_png.byte_size, png.len());
        assert_eq!(staged_png.dimensions, Some((640, 480)));
        assert_eq!(std::fs::read(&staged_png.path).expect("read png"), png);

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0xFF, 0xD9];
        let staged_jpg = tracker
            .stage_image(&jpeg, PastedImageFormat::Jpeg)
            .expect("stage valid jpeg");
        assert!(staged_jpg.path.exists());
        assert_eq!(
            staged_jpg.path.extension().and_then(|e| e.to_str()),
            Some("jpg")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = std::fs::metadata(&dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "staging directory must be 0700");

            let file_mode = std::fs::metadata(&staged_png.path)
                .expect("file meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600, "staged image file must be 0600");
        }

        // Cancel cleanup removes the staged PNG immediately while leaving JPEG intact.
        let removed = tracker.remove_staged(std::slice::from_ref(&staged_png.path));
        assert_eq!(removed, 1);
        assert!(!staged_png.path.exists());
        assert!(staged_jpg.path.exists());
        assert_eq!(
            tracker.tracked_paths(),
            std::slice::from_ref(&staged_jpg.path)
        );

        // Dropping tracker cleans up remaining tracked files.
        let jpg_path = staged_jpg.path.clone();
        drop(tracker);
        assert!(
            !jpg_path.exists(),
            "dropping tracker must remove remaining tracked staged files"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ttl_stale_cleanup_removes_expired_files_and_preserves_fresh_and_unrelated_files() {
        let dir = unique_test_dir("ttl");
        std::fs::create_dir_all(&dir).expect("create ttl dir");

        let staged = stage_clipboard_image_in(
            &dir,
            &minimal_png_bytes(16, 16),
            PastedImageFormat::Png,
            MAX_PASTED_IMAGE_BYTES,
        )
        .expect("stage file");
        let unrelated = dir.join("keep-me.txt");
        std::fs::write(&unrelated, b"do not touch").expect("write unrelated");

        let mtime = std::fs::metadata(&staged.path)
            .expect("meta")
            .modified()
            .expect("mtime");

        // Fresh file (1 minute old vs 6-hour TTL) is preserved.
        let fresh_now = mtime + Duration::from_secs(60);
        assert_eq!(
            cleanup_staged_media_at(&dir, DEFAULT_STAGED_MEDIA_TTL, fresh_now),
            0
        );
        assert!(staged.path.exists());
        assert!(unrelated.exists());

        // Expired file (7 hours old vs 6-hour TTL) is deleted; unrelated file is untouched.
        let expired_now = mtime + Duration::from_secs(7 * 60 * 60);
        assert_eq!(
            cleanup_staged_media_at(&dir, DEFAULT_STAGED_MEDIA_TTL, expired_now),
            1
        );
        assert!(!staged.path.exists());
        assert!(unrelated.exists());
        assert!(
            staged
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(STAGED_MEDIA_FILE_PREFIX))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_target_guard_allows_local_and_blocks_remote_sessions() {
        let pane = PaneId(3);
        let local = sample_session("s-local-1", Some("Alpha"), Some("t1"));

        // Local session allowed.
        let target = check_media_paste_target(pane, Some(&local), None).expect("local allowed");
        assert_eq!(target.pane_id, pane);
        assert_eq!(target.session_id, "s-local-1");
        assert_eq!(target.display_label, "t1 · Alpha");

        // Explicit "local" / "localhost" alias is also allowed.
        assert!(check_media_paste_target(pane, Some(&local), Some("local")).is_ok());
        assert!(check_media_paste_target(pane, Some(&local), Some("localhost")).is_ok());

        // Remote Space alias blocks paste.
        assert_eq!(
            check_media_paste_target(pane, Some(&local), Some("gpu-01")),
            Err(MediaPasteError::RemoteTargetUnsupported {
                machine: "gpu-01".to_owned()
            })
        );

        // Remote session label blocks paste even in local Space.
        let mut labeled = local.clone();
        labeled
            .labels
            .insert("machine".to_owned(), "prod-box".to_owned());
        assert_eq!(
            detect_remote_machine(Some(&labeled), None).as_deref(),
            Some("prod-box")
        );
        assert_eq!(
            check_media_paste_target(pane, Some(&labeled), None),
            Err(MediaPasteError::RemoteTargetUnsupported {
                machine: "prod-box".to_owned()
            })
        );

        // Federated remote address prefix (`staging:t4`) blocks paste.
        let addr_remote = sample_session("s-2", Some("Worker"), Some("staging:t4"));
        assert_eq!(
            check_media_paste_target(pane, Some(&addr_remote), None),
            Err(MediaPasteError::RemoteTargetUnsupported {
                machine: "staging".to_owned()
            })
        );

        // Federated remote session ID prefix (`devbox:s-9`) blocks paste.
        let id_remote = sample_session("devbox:s-9", Some("Shell"), None);
        assert_eq!(
            check_media_paste_target(pane, Some(&id_remote), None),
            Err(MediaPasteError::RemoteTargetUnsupported {
                machine: "devbox".to_owned()
            })
        );

        // Missing or exited local session returns NoTargetSession.
        assert_eq!(
            check_media_paste_target(pane, None, None),
            Err(MediaPasteError::NoTargetSession)
        );
        let mut exited = local;
        exited.process = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 2_000,
        };
        assert_eq!(
            check_media_paste_target(pane, Some(&exited), None),
            Err(MediaPasteError::NoTargetSession)
        );
    }

    #[test]
    fn extract_clipboard_payload_prioritizes_files_over_fallback_string_and_supports_images() {
        // Finder copy produces ExternalPaths + fallback String -> Files wins!
        let finder_item = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths(
                    vec![PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/c.txt")].into(),
                )),
                ClipboardEntry::String(ClipboardString::new("/tmp/a b.png\n/tmp/c.txt".to_owned())),
            ],
        };
        assert_eq!(
            extract_clipboard_payload(&finder_item),
            ClipboardPayload::Files(vec![
                PathBuf::from("/tmp/a b.png"),
                PathBuf::from("/tmp/c.txt"),
            ])
        );

        // Image clipboard item -> Image.
        let png = minimal_png_bytes(10, 20);
        let img_item = ClipboardItem::new_image(&Image {
            format: ImageFormat::Png,
            bytes: png.clone(),
            id: 7,
        });
        assert_eq!(
            extract_clipboard_payload(&img_item),
            ClipboardPayload::Image {
                format: PastedImageFormat::Png,
                bytes: png,
            }
        );

        // Plain string -> Text.
        let text_item = ClipboardItem::new_string("hello world".to_owned());
        assert_eq!(
            extract_clipboard_payload(&text_item),
            ClipboardPayload::Text("hello world".to_owned())
        );

        // Empty item -> Empty.
        let empty = ClipboardItem { entries: vec![] };
        assert_eq!(extract_clipboard_payload(&empty), ClipboardPayload::Empty);
    }

    #[test]
    fn pending_media_paste_summaries_and_error_notices() {
        let session = sample_session("s-1", Some("Lead"), Some("t1"));
        let target = check_media_paste_target(PaneId(1), Some(&session), None).unwrap();

        let pending = PendingMediaPaste::from_paths(
            target.clone(),
            &[
                PathBuf::from("/tmp/one.txt"),
                PathBuf::from("/tmp/two.txt"),
                PathBuf::from("/tmp/three.txt"),
                PathBuf::from("/tmp/four.txt"),
            ],
            MediaPasteSource::DroppedFiles,
        )
        .expect("pending");
        assert_eq!(pending.summary_title(), "4 files ready to paste");
        assert!(pending.item_list_summary().contains("+1 more"));
        assert!(pending.staged_temp_paths().is_empty());

        let notice = MediaPasteNotice::from_error(
            Some(PaneId(1)),
            MediaPasteError::ImageTooLarge {
                bytes: 20 * 1024 * 1024,
                max_bytes: MAX_PASTED_IMAGE_BYTES,
            },
        );
        assert_eq!(notice.title, "Image too large to paste");
        assert!(notice.detail.contains("20.0 MB"));
        assert!(notice.detail.contains("16.0 MB"));
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(2048), "2.0 KB");
        assert_eq!(format_byte_size(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(
            detect_image_dimensions(b"GIF89a\x20\x00\x10\x00"),
            Some((32, 16))
        );
        // Minimal JPEG with SOI + SOF0 marker (height=480, width=640).
        let jpeg_sof0 = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03, 0x01, 0x11,
            0x00, 0xFF, 0xD9,
        ];
        assert_eq!(detect_image_dimensions(&jpeg_sof0), Some((640, 480)));

        // Verify all PastedImageFormat conversions, extensions, and labels.
        let formats = [
            (ImageFormat::Png, "png", "PNG"),
            (ImageFormat::Jpeg, "jpg", "JPEG"),
            (ImageFormat::Webp, "webp", "WebP"),
            (ImageFormat::Gif, "gif", "GIF"),
            (ImageFormat::Svg, "svg", "SVG"),
            (ImageFormat::Bmp, "bmp", "BMP"),
            (ImageFormat::Tiff, "tiff", "TIFF"),
            (ImageFormat::Ico, "ico", "ICO"),
            (ImageFormat::Pnm, "pnm", "PNM"),
        ];
        for (gpui_fmt, ext, label) in formats {
            let fmt = PastedImageFormat::from(gpui_fmt);
            assert_eq!(fmt.extension(), ext);
            assert_eq!(fmt.label(), label);
        }

        // Verify directory vs file metadata in PendingMediaPaste::from_paths.
        let dir = unique_test_dir("meta");
        std::fs::create_dir_all(&dir).expect("create meta dir");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"hello").expect("write note");
        let real_pending = PendingMediaPaste::from_paths(
            target.clone(),
            &[dir.clone(), file.clone()],
            MediaPasteSource::ClipboardFiles,
        )
        .expect("real pending");
        assert_eq!(real_pending.source_badge(), "FILES");
        assert!(real_pending.items[0].is_dir);
        assert_eq!(real_pending.items[1].byte_size, Some(5));
        assert!(real_pending.item_list_summary().contains("note.txt (5 B)"));
        assert_eq!(
            real_pending.confirmed_status_message(),
            "Pasted 2 file paths"
        );

        // Verify PendingMediaPaste::from_staged_image summary and bracketed encoding.
        let staged = stage_clipboard_image_in(
            &dir,
            &minimal_png_bytes(120, 80),
            PastedImageFormat::Png,
            MAX_PASTED_IMAGE_BYTES,
        )
        .expect("stage png");
        let img_pending = PendingMediaPaste::from_staged_image(target, &staged).expect("img");
        assert_eq!(img_pending.source_badge(), "IMAGE");
        assert!(img_pending.summary_title().contains("120×80"));
        assert_eq!(img_pending.staged_temp_paths(), vec![staged.path.clone()]);
        assert_eq!(
            img_pending.confirmed_status_message(),
            "Pasted PNG image path"
        );
        let bracketed = img_pending.encode_for_pty(true);
        assert!(bracketed.starts_with(b"\x1b[200~"));
        assert!(bracketed.ends_with(b"\x1b[201~"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

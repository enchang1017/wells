//! Durable preservation records, trust validation, stale-directory fallback, and idempotent
//! crash-recovery planning for `wells` (F39, ADR-0023).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use wells_protocol::{
    AgentKind, JsonRpcError, RecoverySkipReason, RecoverySource, SessionId, SessionInfo,
    SessionMeta,
};

use crate::adapters::AgentRegistry;
use crate::error::CoreError;
use crate::pid::is_process_alive;
use crate::session::{TargetCandidate, TargetLookupPolicy, resolve_target_candidates};
use crate::statefile::{is_temp_state_file, read_json, write_json_atomic};

/// Current on-disk [`RecoveryRecord`] schema version.
pub const RECOVERY_RECORD_SCHEMA_VERSION: u32 = 1;

/// Sub-directory of `state_dir` holding one `<session_id>.json` preservation record per session.
pub const RECOVERY_DIR_NAME: &str = "recovery";

/// Environment variable that disables automatic startup recovery when set to `1`/`true`.
pub const ENV_WELLS_DISABLE_AUTO_RECOVERY: &str = "WELLS_DISABLE_AUTO_RECOVERY";

fn is_false(v: &bool) -> bool {
    !*v
}

/// Recovery hint received in-band from PTY output via OSC 7577.
///
/// Stored separately from explicit user-configured `--resume-cmd` so trust validation always
/// distinguishes untrusted PTY output from trusted RPC/CLI configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Osc7577Hint {
    /// Working directory reported in the OSC 7577 sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Decoded base64 `argv=` vector, if provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    /// Raw `resume=` or `cmd=` string, if provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_cmd: Option<String>,
    /// Agent identifier (`agent=`), if provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Vendor-native session/conversation hash (`session_hash=` / `session=` / `sid=`), if provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_hash: Option<String>,
    /// Optional `preserve=` hint emitted by the program (never unilaterally enables preservation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserve_hint: Option<bool>,
    /// `true` iff the sequence carried a valid SHA-256 `mac=` matching the session's `OSC7577_TOKEN`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub authenticated: bool,
    /// UNIX epoch timestamp in milliseconds when the hint was recorded.
    #[serde(default)]
    pub received_at_ms: u64,
}

/// Durable sidecar preservation & recovery record stored at `<state_dir>/recovery/<session_id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryRecord {
    /// On-disk schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Session identifier.
    pub session_id: SessionId,
    /// Monotonic short terminal address (e.g., `"t1"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional human-readable session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Labels attached to the session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Original spawn command and arguments.
    #[serde(default)]
    pub command: Vec<String>,
    /// Original spawn working directory.
    pub cwd: String,
    /// Latest known working directory (updated live via OSC 7 or OSC 7577).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cwd: Option<String>,
    /// Last known terminal width.
    #[serde(default = "default_cols")]
    pub cols: u16,
    /// Last known terminal height.
    #[serde(default = "default_rows")]
    pub rows: u16,
    /// Cross-vendor agent identity, team hierarchy, and vendor-native session hash.
    #[serde(default)]
    pub meta: SessionMeta,
    /// Explicit preservation opt-in (`true` only when configured via `session.preserve` / `--preserve`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub preserved: bool,
    /// Explicit user-configured recovery command (`--resume-cmd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_command: Option<String>,
    /// Last resolved or configured recovery source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_source: Option<RecoverySource>,
    /// Latest OSC 7577 hint observed from the PTY stream (cleared on OSC 7577 `clear=1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc7577_hint: Option<Osc7577Hint>,
    /// `true` when explicitly terminated via `session.kill` or `session.remove --force`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual_terminated: bool,
    /// `true` when interrupted by daemon shutdown (`shutdown_all`) or daemon crash reconciliation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub interrupted_by_daemon: bool,
    /// `true` when the child exited on its own while the daemon remained alive.
    #[serde(default, skip_serializing_if = "is_false")]
    pub exited_cleanly: bool,
    /// Prior session ID this session was recovered from, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_from_session_id: Option<SessionId>,
    /// Newer session ID that already recovered this record (prevents multi-restart duplicates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_into_session_id: Option<SessionId>,
    /// PID of the daemon owning this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_pid: Option<u32>,
    /// Creation timestamp in milliseconds.
    #[serde(default)]
    pub created_at_ms: u64,
    /// Last modification timestamp in milliseconds.
    #[serde(default)]
    pub updated_at_ms: u64,
}

fn default_schema_version() -> u32 {
    RECOVERY_RECORD_SCHEMA_VERSION
}

fn default_cols() -> u16 {
    wells_protocol::DEFAULT_COLS
}

fn default_rows() -> u16 {
    wells_protocol::DEFAULT_ROWS
}

impl RecoveryRecord {
    /// Builds an initial [`RecoveryRecord`] for a freshly spawned session.
    pub fn from_spawn(
        session: &SessionInfo,
        daemon_pid: Option<u32>,
        recovered_from_session_id: Option<SessionId>,
        now_ms: u64,
    ) -> Self {
        Self {
            schema_version: RECOVERY_RECORD_SCHEMA_VERSION,
            session_id: session.id.clone(),
            address: session.address.clone(),
            name: session.name.clone(),
            labels: session.labels.clone(),
            command: session.command.clone(),
            cwd: session.cwd.clone(),
            last_cwd: Some(session.cwd.clone()),
            cols: session.cols,
            rows: session.rows,
            meta: session.meta.clone(),
            preserved: false,
            recovery_command: None,
            recovery_source: None,
            osc7577_hint: None,
            manual_terminated: false,
            interrupted_by_daemon: false,
            exited_cleanly: false,
            recovered_from_session_id,
            recovered_into_session_id: None,
            daemon_pid,
            created_at_ms: session.created_at_ms,
            updated_at_ms: now_ms,
        }
    }

    /// Returns the effective latest known working directory (`last_cwd` if set, otherwise `cwd`).
    pub fn effective_last_cwd(&self) -> &str {
        self.last_cwd
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.cwd)
    }

    /// Returns `true` if the session has reached a terminal state (exited, killed, or interrupted).
    pub fn is_terminal(&self) -> bool {
        self.manual_terminated || self.interrupted_by_daemon || self.exited_cleanly
    }
}

/// Returns `<state_dir>/recovery`.
pub fn recovery_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(RECOVERY_DIR_NAME)
}

/// Returns `<state_dir>/recovery/<session_id>.json`, rejecting unsafe session IDs.
pub fn recovery_record_path(state_dir: &Path, id: &SessionId) -> Result<PathBuf, CoreError> {
    let raw = id.as_str();
    let safe = !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !safe {
        return Err(CoreError::UnsafeSessionId { id: raw.to_owned() });
    }
    Ok(recovery_dir(state_dir).join(format!("{raw}.json")))
}

/// Result of scanning `<state_dir>/recovery`.
#[derive(Debug, Default)]
pub struct RecoveryScan {
    /// Successfully decoded records ordered oldest-first by `(created_at_ms, session_id)`.
    pub records: Vec<RecoveryRecord>,
    /// Files that failed to decode, with diagnostic error text.
    pub invalid: Vec<(PathBuf, String)>,
}

/// Scans all persisted [`RecoveryRecord`] files under `<state_dir>/recovery`.
pub fn scan_recovery_records(state_dir: &Path) -> Result<RecoveryScan, CoreError> {
    let dir = recovery_dir(state_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(RecoveryScan::default()),
        Err(err) => return Err(err.into()),
    };

    let mut scan = RecoveryScan::default();
    for entry in entries {
        let path = entry?.path();
        let is_json = path.extension().is_some_and(|ext| ext == "json");
        if !is_json || is_temp_state_file(&path) {
            continue;
        }
        match read_json::<RecoveryRecord>(&path) {
            Ok(Some(record)) => scan.records.push(record),
            Ok(None) => {}
            Err(err) => scan.invalid.push((path, err.to_string())),
        }
    }
    scan.records
        .sort_by(|a, b| (a.created_at_ms, &a.session_id).cmp(&(b.created_at_ms, &b.session_id)));
    Ok(scan)
}

/// Resolves a target string against persisted [`RecoveryRecord`]s (newest wins for reused names).
pub fn resolve_recovery_record<'a>(
    records: &'a [RecoveryRecord],
    target: &str,
) -> Result<&'a RecoveryRecord, JsonRpcError> {
    let mut newest_first: Vec<&RecoveryRecord> = records.iter().collect();
    newest_first
        .sort_by(|a, b| (b.created_at_ms, &b.session_id).cmp(&(a.created_at_ms, &a.session_id)));
    let id = resolve_target_candidates(
        newest_first.iter().map(|r| TargetCandidate {
            id: &r.session_id,
            address: r.address.as_deref(),
            name: r.name.as_deref(),
            is_exited: r.is_terminal(),
        }),
        target,
        TargetLookupPolicy::HistoryNewest,
    )?;
    newest_first
        .into_iter()
        .find(|r| r.session_id == id)
        .ok_or_else(|| JsonRpcError::session_not_found(target))
}

/// Returns `true` when automatic startup recovery is disabled via `WELLS_DISABLE_AUTO_RECOVERY`.
pub fn auto_recovery_disabled_from_env() -> bool {
    env::var(ENV_WELLS_DISABLE_AUTO_RECOVERY)
        .ok()
        .is_some_and(|raw| {
            let v = raw.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        })
}

/// Daemon-side atomic store for [`RecoveryRecord`]s under `<state_dir>/recovery/`.
pub struct RecoveryStore {
    state_dir: PathBuf,
    daemon_pid: u32,
    live: Mutex<HashMap<SessionId, RecoveryRecord>>,
}

impl RecoveryStore {
    /// Opens `<state_dir>/recovery` (mode `0700`) and reconciles any unfinished records whose
    /// owning daemon process is no longer alive as `interrupted_by_daemon = true`.
    pub fn open(state_dir: &Path, now_ms: u64) -> Result<(Self, usize), CoreError> {
        Self::open_with_owner(state_dir, now_ms, std::process::id(), is_process_alive)
    }

    /// Opens the recovery store with explicit `daemon_pid` and process-liveness check (for tests).
    pub fn open_with_owner<F>(
        state_dir: &Path,
        now_ms: u64,
        daemon_pid: u32,
        mut is_alive: F,
    ) -> Result<(Self, usize), CoreError>
    where
        F: FnMut(u32) -> bool,
    {
        let dir = recovery_dir(state_dir);
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;

        let entries = fs::read_dir(&dir)?;
        let mut reconciled = 0usize;

        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(err) => {
                    eprintln!("warning: skipping unreadable entry in {dir:?}: {err}");
                    continue;
                }
            };
            let is_json = path.extension().is_some_and(|ext| ext == "json");
            if !is_json || is_temp_state_file(&path) {
                continue;
            }
            let mut record = match read_json::<RecoveryRecord>(&path) {
                Ok(Some(rec)) => rec,
                Ok(None) => continue,
                Err(err) => {
                    eprintln!("warning: skipping corrupt recovery record {path:?}: {err}");
                    continue;
                }
            };
            if record.is_terminal() {
                continue;
            }
            let expected_path = match recovery_record_path(state_dir, &record.session_id) {
                Ok(p) => p,
                Err(_) => continue,
            };
            if expected_path != path {
                continue;
            }
            if is_owner_daemon_alive(record.daemon_pid, daemon_pid, &mut is_alive) {
                continue;
            }
            record.interrupted_by_daemon = true;
            record.updated_at_ms = now_ms;
            if let Err(err) = write_json_atomic(&expected_path, &record) {
                eprintln!(
                    "warning: failed to reconcile crashed recovery record {expected_path:?}: {err}"
                );
            } else {
                reconciled += 1;
            }
        }

        Ok((
            Self {
                state_dir: state_dir.to_path_buf(),
                daemon_pid,
                live: Mutex::new(HashMap::new()),
            },
            reconciled,
        ))
    }

    /// Returns the state directory backing this store.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Returns the PID of the daemon that opened this store.
    pub fn daemon_pid(&self) -> u32 {
        self.daemon_pid
    }

    /// Inserts or updates a live record in memory and atomically persists it when durable state
    /// warrants persistence (or unconditionally updates if already persisted).
    pub fn register_spawn(&self, record: RecoveryRecord) -> Result<(), CoreError> {
        let id = record.session_id.clone();
        let should_write = record.preserved || record.recovered_from_session_id.is_some();
        if should_write {
            let path = recovery_record_path(&self.state_dir, &id)?;
            write_json_atomic(&path, &record)?;
        }
        let mut live = self.live.lock().expect("recovery store mutex poisoned");
        live.insert(id, record);
        Ok(())
    }

    /// Mutates a live record in memory and atomically writes it to disk when the record is
    /// preserved, has been modified into a preserved/terminated state, or already exists on disk.
    pub fn update_live<F>(
        &self,
        id: &SessionId,
        mutator: F,
    ) -> Result<Option<RecoveryRecord>, CoreError>
    where
        F: FnOnce(&mut RecoveryRecord),
    {
        let mut live = self.live.lock().expect("recovery store mutex poisoned");
        let Some(current) = live.get(id) else {
            return Ok(None);
        };
        let mut next = current.clone();
        mutator(&mut next);
        let path = recovery_record_path(&self.state_dir, id)?;
        let should_persist = next.preserved
            || next.manual_terminated
            || next.recovered_from_session_id.is_some()
            || path.exists();
        if should_persist {
            write_json_atomic(&path, &next)?;
        }
        live.insert(id.clone(), next.clone());
        Ok(Some(next))
    }

    /// Returns a cloned snapshot of a live recovery record, if tracked.
    pub fn get_live(&self, id: &SessionId) -> Option<RecoveryRecord> {
        let live = self.live.lock().expect("recovery store mutex poisoned");
        live.get(id).cloned()
    }

    /// Atomically updates an on-disk historical record (e.g., recording `recovered_into_session_id`).
    pub fn update_persisted<F>(
        &self,
        id: &SessionId,
        mutator: F,
    ) -> Result<Option<RecoveryRecord>, CoreError>
    where
        F: FnOnce(&mut RecoveryRecord),
    {
        let path = recovery_record_path(&self.state_dir, id)?;
        let Some(mut record) = read_json::<RecoveryRecord>(&path)? else {
            return Ok(None);
        };
        mutator(&mut record);
        write_json_atomic(&path, &record)?;
        let mut live = self.live.lock().expect("recovery store mutex poisoned");
        if live.contains_key(id) {
            live.insert(id.clone(), record.clone());
        }
        Ok(Some(record))
    }

    /// Scans all persisted recovery records from disk.
    pub fn scan(&self) -> Result<RecoveryScan, CoreError> {
        scan_recovery_records(&self.state_dir)
    }
}

fn is_owner_daemon_alive<F>(
    owner_pid: Option<u32>,
    current_daemon_pid: u32,
    is_alive: &mut F,
) -> bool
where
    F: FnMut(u32) -> bool,
{
    match owner_pid {
        Some(owner) => owner != current_daemon_pid && is_alive(owner),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Command tokenization & strict trust validation (Security Boundary)
// ---------------------------------------------------------------------------

/// Splits a user-provided command string into argv tokens using POSIX-style quoting
/// (`'...'`, `"..."`, `\` escapes), rejecting empty strings, control characters, and
/// unbalanced quotes.
pub fn parse_command_tokens(raw: &str) -> Result<Vec<String>, String> {
    if raw.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err("command must not contain NUL or newline characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("command must not be empty".to_owned());
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => {
                    let Some(next) = chars.next() else {
                        return Err("trailing backslash inside double-quoted string".to_owned());
                    };
                    if matches!(next, '"' | '\\' | '$' | '`') {
                        current.push(next);
                    } else {
                        current.push('\\');
                        current.push(next);
                    }
                }
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            '\\' => {
                let Some(next) = chars.next() else {
                    return Err("trailing backslash in command".to_owned());
                };
                current.push(next);
                in_token = true;
            }
            c if c.is_ascii_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_single || in_double {
        return Err("unbalanced quote in command".to_owned());
    }
    if in_token {
        tokens.push(current);
    }
    if tokens.is_empty() || tokens[0].trim().is_empty() {
        return Err("command executable must not be empty".to_owned());
    }
    Ok(tokens)
}

/// Returns `true` if `s` contains shell metacharacters or control bytes forbidden in untrusted
/// PTY-derived recovery hints (`; | & $ ( ) \` > < \n \r \0`).
pub fn contains_shell_metachar(s: &str) -> bool {
    s.bytes().any(|b| {
        matches!(
            b,
            b';' | b'|' | b'&' | b'$' | b'`' | b'(' | b')' | b'>' | b'<' | b'\n' | b'\r' | 0
        ) || b < 0x20
            || b == 0x7f
    })
}

/// Validates a vendor-native session hash before interpolating it into a recovery command.
///
/// Strictly rejects shell metacharacters, whitespace, path separators, leading hyphens (flag
/// injection), and out-of-range lengths.
pub fn is_valid_recovery_hash(hash: &str) -> bool {
    let len = hash.len();
    if !(4..=128).contains(&len) {
        return false;
    }
    if hash.starts_with('-') {
        return false;
    }
    hash.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
}

/// Returns `true` when `argv` invokes a shell or scripting interpreter inline-eval wrapper
/// (`sh -c`, `bash -lc`, `python3 -c`, `node -e`, `osascript -e`, `eval`, etc.).
pub fn is_shell_interpreter_wrapper(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return true;
    };
    let basename = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first.as_str())
        .trim_start_matches('-')
        .to_ascii_lowercase();

    if matches!(basename.as_str(), "eval" | "exec" | "source" | ".") {
        return true;
    }

    let is_shell = matches!(
        basename.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "csh" | "tcsh" | "nu" | "pwsh"
    );
    if is_shell {
        return argv.len() > 1;
    }

    let is_script_interp = matches!(
        basename.as_str(),
        "python" | "python3" | "perl" | "ruby" | "node" | "deno" | "bun" | "osascript" | "env"
    );
    if is_script_interp {
        return argv
            .iter()
            .skip(1)
            .any(|arg| matches!(arg.as_str(), "-c" | "-e" | "--eval" | "-S"));
    }

    false
}

/// Checks whether `binary` resolves to an existing executable file (either directly via path or
/// via `path_env` / `$PATH`).
pub fn resolve_executable_in_path(binary: &str, path_env: Option<&str>) -> bool {
    if binary.is_empty() || binary.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return false;
    }
    if binary.contains('/') {
        return is_executable_file(Path::new(binary));
    }
    let Some(path_str) = path_env else {
        return false;
    };
    for dir in env::split_paths(path_str) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if is_executable_file(&dir.join(binary)) {
            return true;
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

/// Validates whether `argv` strictly matches a built-in coding-agent adapter's native resume
/// command template (e.g., `claude --resume <valid-hash>`, `codex resume <valid-hash>`) with zero
/// shell metacharacters or injected extra arguments.
pub fn validate_builtin_agent_resume_argv(
    argv: &[String],
    registry: &AgentRegistry,
) -> Option<Vec<String>> {
    if argv.len() < 2 {
        return None;
    }
    if argv.iter().any(|tok| contains_shell_metachar(tok)) {
        return None;
    }
    let binary_base = Path::new(&argv[0]).file_name()?.to_str()?;
    for adapter in registry
        .list()
        .iter()
        .filter(|a| a.kind != AgentKind::Shell && !a.resume_args.is_empty())
    {
        if !adapter.matches_binary(binary_base) {
            continue;
        }
        if argv.len() != 1 + adapter.resume_args.len() {
            continue;
        }
        let mut matched = true;
        let mut saw_hash = false;
        for (template, actual) in adapter.resume_args.iter().zip(argv.iter().skip(1)) {
            if template == "{hash}" {
                if !is_valid_recovery_hash(actual) {
                    matched = false;
                    break;
                }
                saw_hash = true;
            } else if template.contains("{hash}") {
                let (prefix, suffix) = template.split_once("{hash}")?;
                let Some(inner) = actual
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.strip_suffix(suffix))
                else {
                    matched = false;
                    break;
                };
                if !is_valid_recovery_hash(inner) {
                    matched = false;
                    break;
                }
                saw_hash = true;
            } else if template != actual {
                matched = false;
                break;
            }
        }
        if matched && saw_hash {
            return Some(argv.to_vec());
        }
    }
    None
}

/// Resolved, validated recovery execution plan produced by [`validate_recovery_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPlan {
    /// Persisted session ID being recovered.
    pub source_session_id: SessionId,
    /// Preferred name (caller handles collision renaming if needed).
    pub name: Option<String>,
    /// Effective verified directory to spawn into.
    pub cwd: String,
    /// Recorded `last_cwd` / `cwd` when directory fallback occurred.
    pub original_cwd: Option<String>,
    /// Validated executable + arguments.
    pub command: Vec<String>,
    /// Trust classification of `command`.
    pub source: RecoverySource,
    /// Structured warnings (stale directory fallback, rejected untrusted OSC 7577 hint, etc.).
    pub warnings: Vec<String>,
}

/// Outcome of validating one persisted [`RecoveryRecord`] for crash/restart recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// Session is eligible and has a validated safe recovery plan.
    Recover(RecoveryPlan),
    /// Session must be skipped, with structured reason and explanation.
    Skip {
        /// Structured skip reason.
        reason: RecoverySkipReason,
        /// Human-readable explanation.
        detail: String,
        /// Any warnings accumulated before skipping.
        warnings: Vec<String>,
    },
}

/// Runtime context passed into [`validate_recovery_plan`].
pub struct RecoveryValidationContext {
    /// Currently live (non-exited) session IDs in the daemon.
    pub active_session_ids: HashSet<SessionId>,
    /// Source session IDs that already have a live recovered session running.
    pub active_recovered_sources: HashSet<SessionId>,
    /// Current daemon process ID (used to detect records owned by another live daemon).
    pub current_daemon_pid: u32,
    /// When `true`, allow recovering preserved sessions that exited cleanly before shutdown.
    /// Manually terminated sessions (`manual_terminated == true`) are ALWAYS excluded.
    pub include_exited: bool,
    /// `PATH` environment variable for executable lookup.
    pub path_env: Option<String>,
    /// Safe interactive fallback shell (`$SHELL` if executable, otherwise `/bin/sh`).
    pub fallback_shell: String,
    /// User home directory fallback when both `last_cwd` and original `cwd` are gone.
    pub home_dir: Option<String>,
    /// Coding-agent adapter registry for validating built-in native resume commands.
    pub registry: AgentRegistry,
}

impl RecoveryValidationContext {
    /// Builds a context from the current OS environment (`PATH`, `SHELL`, `HOME`) and default
    /// [`AgentRegistry`].
    pub fn from_env(
        active_session_ids: HashSet<SessionId>,
        active_recovered_sources: HashSet<SessionId>,
        current_daemon_pid: u32,
        include_exited: bool,
    ) -> Self {
        let path_env = env::var("PATH").ok();
        let fallback_shell = env::var("SHELL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && resolve_executable_in_path(s, path_env.as_deref()))
            .unwrap_or_else(|| "/bin/sh".to_owned());
        let home_dir = env::var("HOME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Self {
            active_session_ids,
            active_recovered_sources,
            current_daemon_pid,
            include_exited,
            path_env,
            fallback_shell,
            home_dir,
            registry: AgentRegistry::load_default(),
        }
    }
}

/// Validates a persisted [`RecoveryRecord`] against the real OS filesystem, `$PATH`, and PID table.
pub fn validate_recovery_plan(
    record: &RecoveryRecord,
    ctx: &RecoveryValidationContext,
) -> RecoveryDecision {
    let path_env = ctx.path_env.as_deref();
    validate_recovery_plan_with(
        record,
        ctx,
        |dir| Path::new(dir).is_dir(),
        |bin| resolve_executable_in_path(bin, path_env),
        is_process_alive,
    )
}

/// Pure, deterministic recovery plan validator with injectable OS predicates for unit testing.
pub fn validate_recovery_plan_with<D, E, P>(
    record: &RecoveryRecord,
    ctx: &RecoveryValidationContext,
    mut dir_exists: D,
    mut exe_exists: E,
    mut pid_alive: P,
) -> RecoveryDecision
where
    D: FnMut(&str) -> bool,
    E: FnMut(&str) -> bool,
    P: FnMut(u32) -> bool,
{
    // 1. Explicit preservation opt-in gate.
    if !record.preserved {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::NotPreserved,
            detail: "session was not explicitly marked preserved".to_owned(),
            warnings: Vec::new(),
        };
    }

    // 2. Manual termination is NEVER resurrected.
    if record.manual_terminated {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::ManuallyTerminated,
            detail: "session was manually terminated and will not be resurrected".to_owned(),
            warnings: Vec::new(),
        };
    }

    // 3. Duplicate-start protection: already live directly or via recovered successor.
    if ctx.active_session_ids.contains(&record.session_id) {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::AlreadyRunning,
            detail: format!("session {} is already running", record.session_id),
            warnings: Vec::new(),
        };
    }
    if ctx.active_recovered_sources.contains(&record.session_id) {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::AlreadyRunning,
            detail: format!(
                "preserved session {} already has a live recovered session",
                record.session_id
            ),
            warnings: Vec::new(),
        };
    }
    if let Some(ref successor_id) = record.recovered_into_session_id {
        if ctx.active_session_ids.contains(successor_id) {
            return RecoveryDecision::Skip {
                reason: RecoverySkipReason::AlreadyRunning,
                detail: format!(
                    "preserved session {} is already running as recovered session {successor_id}",
                    record.session_id
                ),
                warnings: Vec::new(),
            };
        }
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::AlreadyRecovered,
            detail: format!(
                "preserved session {} was superseded by recovered session {successor_id}",
                record.session_id
            ),
            warnings: Vec::new(),
        };
    }

    // 4. Another live daemon owns this record.
    if is_owner_daemon_alive(record.daemon_pid, ctx.current_daemon_pid, &mut pid_alive) {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::OwnerAlive,
            detail: format!(
                "session {} belongs to another running daemon (pid {})",
                record.session_id,
                record.daemon_pid.unwrap_or_default()
            ),
            warnings: Vec::new(),
        };
    }

    // 5. Clean exit exclusion (unless caller explicitly passed `include_exited`).
    if record.exited_cleanly && !record.interrupted_by_daemon && !ctx.include_exited {
        return RecoveryDecision::Skip {
            reason: RecoverySkipReason::ExitedCleanly,
            detail: "session exited cleanly before daemon shutdown/crash".to_owned(),
            warnings: Vec::new(),
        };
    }

    let mut warnings: Vec<String> = Vec::new();

    // 6. Resolve working directory with safe stale-directory fallback.
    let (cwd, original_cwd) = resolve_recovery_cwd(
        record,
        ctx.home_dir.as_deref(),
        &mut dir_exists,
        &mut warnings,
    );

    // 7. Validate and select recovery command in strict trust order.
    // Tier 1: User-explicit `--resume-cmd`
    if let Some(ref raw_user_cmd) = record.recovery_command {
        match parse_command_tokens(raw_user_cmd) {
            Ok(argv) => {
                if exe_exists(&argv[0]) {
                    return RecoveryDecision::Recover(RecoveryPlan {
                        source_session_id: record.session_id.clone(),
                        name: record.name.clone(),
                        cwd,
                        original_cwd,
                        command: argv,
                        source: RecoverySource::UserExplicit,
                        warnings,
                    });
                }
                let detail = format!(
                    "configured recovery command executable {:?} does not exist or is not executable",
                    argv[0]
                );
                warnings.push(detail.clone());
                return RecoveryDecision::Skip {
                    reason: RecoverySkipReason::InvalidCommand,
                    detail,
                    warnings,
                };
            }
            Err(err) => {
                let detail = format!("configured recovery command is invalid: {err}");
                warnings.push(detail.clone());
                return RecoveryDecision::Skip {
                    reason: RecoverySkipReason::InvalidCommand,
                    detail,
                    warnings,
                };
            }
        }
    }

    // Tier 2: OSC 7577 PTY hint (strictly untrusted unless allowlisted or MAC-authenticated)
    let mut rejected_osc7577 = false;
    if let Some(ref hint) = record.osc7577_hint {
        match evaluate_osc7577_hint(hint, record, &ctx.registry, &mut exe_exists) {
            Osc7577Validation::Trusted(argv) => {
                return RecoveryDecision::Recover(RecoveryPlan {
                    source_session_id: record.session_id.clone(),
                    name: record.name.clone(),
                    cwd,
                    original_cwd,
                    command: argv,
                    source: RecoverySource::Osc7577,
                    warnings,
                });
            }
            Osc7577Validation::Rejected(reason) => {
                rejected_osc7577 = true;
                warnings.push(reason);
            }
            Osc7577Validation::None => {}
        }
    }

    // Tier 3: Built-in agent adapter native resume from persisted `agent_session_hash`
    if let Some(hash) = record
        .meta
        .agent_session_hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        if !is_valid_recovery_hash(hash) {
            warnings.push(format!(
                "ignored invalid persisted agent_session_hash {hash:?} during recovery"
            ));
        } else {
            let resolved_kind = record
                .meta
                .agent_kind
                .clone()
                .unwrap_or_else(|| ctx.registry.detect_from_command(&record.command));
            if let Some(adapter) = ctx.registry.get(&resolved_kind)
                && adapter.kind != AgentKind::Shell
                && !adapter.resume_args.is_empty()
            {
                let cmd = ctx.registry.build_resume_command_for(
                    Some(&resolved_kind),
                    &record.command,
                    Some(hash),
                );
                if validate_builtin_agent_resume_argv(&cmd, &ctx.registry).is_some() {
                    if exe_exists(&cmd[0]) {
                        return RecoveryDecision::Recover(RecoveryPlan {
                            source_session_id: record.session_id.clone(),
                            name: record.name.clone(),
                            cwd,
                            original_cwd,
                            command: cmd,
                            source: RecoverySource::AgentAdapter,
                            warnings,
                        });
                    }
                    warnings.push(format!(
                        "agent adapter resume binary {:?} not found on PATH; falling back safely",
                        cmd[0]
                    ));
                }
            }
        }
    }

    // Tier 4: Original spawn command (unless an untrusted OSC 7577 command was rejected, in which
    // case we drop directly to a clean interactive shell so we never re-run a script that emitted
    // untrusted recovery metadata) or safe interactive shell fallback.
    if !rejected_osc7577 && !record.command.is_empty() && exe_exists(&record.command[0]) {
        return RecoveryDecision::Recover(RecoveryPlan {
            source_session_id: record.session_id.clone(),
            name: record.name.clone(),
            cwd,
            original_cwd,
            command: record.command.clone(),
            source: RecoverySource::OriginalCommand,
            warnings,
        });
    }

    if !rejected_osc7577 && !record.command.is_empty() {
        warnings.push(format!(
            "original command {:?} is no longer executable; falling back to shell {:?}",
            record.command[0], ctx.fallback_shell
        ));
    }

    let shell_cmd = if exe_exists(&ctx.fallback_shell) {
        ctx.fallback_shell.clone()
    } else {
        "/bin/sh".to_owned()
    };

    RecoveryDecision::Recover(RecoveryPlan {
        source_session_id: record.session_id.clone(),
        name: record.name.clone(),
        cwd,
        original_cwd,
        command: vec![shell_cmd],
        source: RecoverySource::ShellFallback,
        warnings,
    })
}

enum Osc7577Validation {
    Trusted(Vec<String>),
    Rejected(String),
    None,
}

fn evaluate_osc7577_hint<E>(
    hint: &Osc7577Hint,
    record: &RecoveryRecord,
    registry: &AgentRegistry,
    exe_exists: &mut E,
) -> Osc7577Validation
where
    E: FnMut(&str) -> bool,
{
    // Case A: Explicit `argv=` or `resume=`/`cmd=` inside OSC 7577.
    if let Some(ref raw_cmd) = hint.resume_cmd {
        if contains_shell_metachar(raw_cmd) {
            return Osc7577Validation::Rejected(format!(
                "rejected untrusted OSC 7577 recovery command containing shell metacharacters: {raw_cmd:?}"
            ));
        }
        let argv = match parse_command_tokens(raw_cmd) {
            Ok(tokens) => tokens,
            Err(err) => {
                return Osc7577Validation::Rejected(format!(
                    "rejected malformed OSC 7577 recovery command ({err}): {raw_cmd:?}"
                ));
            }
        };
        return validate_osc7577_argv(&argv, hint.authenticated, registry, exe_exists);
    }

    if let Some(ref argv) = hint.argv {
        return validate_osc7577_argv(argv, hint.authenticated, registry, exe_exists);
    }

    // Case B: Structured `agent=` + `session_hash=` hint inside OSC 7577.
    if let Some(ref raw_hash) = hint.session_hash {
        let hash = raw_hash.trim();
        if !is_valid_recovery_hash(hash) {
            return Osc7577Validation::Rejected(format!(
                "rejected untrusted OSC 7577 session_hash {raw_hash:?}: failed strict identifier validation"
            ));
        }
        let kind: Option<AgentKind> = hint
            .agent
            .as_deref()
            .and_then(|a| a.parse::<AgentKind>().ok())
            .or_else(|| record.meta.agent_kind.clone());
        if let Some(ref k) = kind
            && let Some(adapter) = registry.get(k)
            && adapter.kind != AgentKind::Shell
            && !adapter.resume_args.is_empty()
        {
            let cmd = registry.build_resume_command_for(Some(k), &record.command, Some(hash));
            if validate_builtin_agent_resume_argv(&cmd, registry).is_some() {
                if exe_exists(&cmd[0]) {
                    return Osc7577Validation::Trusted(cmd);
                }
                return Osc7577Validation::Rejected(format!(
                    "OSC 7577 agent resume binary {:?} not found on PATH; falling back safely",
                    cmd[0]
                ));
            }
        }
    }

    Osc7577Validation::None
}

fn validate_osc7577_argv<E>(
    argv: &[String],
    authenticated: bool,
    registry: &AgentRegistry,
    exe_exists: &mut E,
) -> Osc7577Validation
where
    E: FnMut(&str) -> bool,
{
    if argv.is_empty() {
        return Osc7577Validation::Rejected("rejected empty OSC 7577 argv".to_owned());
    }
    if argv.iter().any(|tok| contains_shell_metachar(tok)) {
        return Osc7577Validation::Rejected(format!(
            "rejected untrusted OSC 7577 recovery argv containing shell metacharacters: {:?}",
            argv.join(" ")
        ));
    }
    if is_shell_interpreter_wrapper(argv) {
        return Osc7577Validation::Rejected(format!(
            "rejected untrusted OSC 7577 shell/interpreter wrapper command: {:?}",
            argv.join(" ")
        ));
    }

    // Allowlist 1: Built-in coding-agent adapter native resume command.
    if let Some(trusted) = validate_builtin_agent_resume_argv(argv, registry) {
        if exe_exists(&trusted[0]) {
            return Osc7577Validation::Trusted(trusted);
        }
        return Osc7577Validation::Rejected(format!(
            "OSC 7577 agent resume binary {:?} not found on PATH; falling back safely",
            trusted[0]
        ));
    }

    // Allowlist 2: Cryptographically authenticated via per-session `OSC7577_TOKEN` SHA-256 MAC.
    if authenticated {
        if exe_exists(&argv[0]) {
            return Osc7577Validation::Trusted(argv.to_vec());
        }
        return Osc7577Validation::Rejected(format!(
            "authenticated OSC 7577 executable {:?} does not exist or is not executable; falling back safely",
            argv[0]
        ));
    }

    Osc7577Validation::Rejected(format!(
        "rejected untrusted OSC 7577 recovery command {:?}: not a built-in agent resume command and missing valid OSC7577_TOKEN MAC",
        argv.join(" ")
    ))
}

fn resolve_recovery_cwd<D>(
    record: &RecoveryRecord,
    home_dir: Option<&str>,
    dir_exists: &mut D,
    warnings: &mut Vec<String>,
) -> (String, Option<String>)
where
    D: FnMut(&str) -> bool,
{
    let preferred = record
        .last_cwd
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            record
                .osc7577_hint
                .as_ref()
                .and_then(|h| h.cwd.as_deref())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&record.cwd);

    if dir_exists(preferred) {
        return (preferred.to_owned(), None);
    }

    // Preferred directory is stale/deleted -> walk safe fallback chain.
    let mut candidates: Vec<&str> = Vec::new();
    if record.cwd != preferred && !record.cwd.is_empty() {
        candidates.push(&record.cwd);
    }
    if let Some(home) = home_dir
        && !home.is_empty()
    {
        candidates.push(home);
    }
    candidates.push("/tmp");
    candidates.push("/");

    let resolved = candidates
        .into_iter()
        .find(|cand| dir_exists(cand))
        .unwrap_or("/")
        .to_owned();

    warnings.push(format!(
        "recorded directory {:?} no longer exists; falling back to {:?}",
        preferred, resolved
    ));
    (resolved, Some(preferred.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statefile::test_support::TempDir;

    fn sample_ctx() -> RecoveryValidationContext {
        RecoveryValidationContext {
            active_session_ids: HashSet::new(),
            active_recovered_sources: HashSet::new(),
            current_daemon_pid: 9999,
            include_exited: false,
            path_env: Some("/usr/bin:/bin".into()),
            fallback_shell: "/bin/zsh".into(),
            home_dir: Some("/Users/dev".into()),
            registry: AgentRegistry::builtin(),
        }
    }

    fn sample_preserved_record(id: &str) -> RecoveryRecord {
        RecoveryRecord {
            schema_version: RECOVERY_RECORD_SCHEMA_VERSION,
            session_id: SessionId::new(id),
            address: Some("t1".into()),
            name: Some("dev".into()),
            labels: BTreeMap::new(),
            command: vec!["/bin/zsh".into()],
            cwd: "/workspace/root".into(),
            last_cwd: Some("/workspace/root/sub".into()),
            cols: 120,
            rows: 36,
            meta: SessionMeta::default(),
            preserved: true,
            recovery_command: None,
            recovery_source: None,
            osc7577_hint: None,
            manual_terminated: false,
            interrupted_by_daemon: true,
            exited_cleanly: false,
            recovered_from_session_id: None,
            recovered_into_session_id: None,
            daemon_pid: Some(1111),
            created_at_ms: 100,
            updated_at_ms: 200,
        }
    }

    #[test]
    fn parse_command_tokens_handles_quotes_and_rejects_broken_input() {
        assert_eq!(
            parse_command_tokens("claude --resume 'sess 01' \"--flag=a b\"").unwrap(),
            vec!["claude", "--resume", "sess 01", "--flag=a b"]
        );
        assert!(parse_command_tokens("").is_err());
        assert!(parse_command_tokens("   ").is_err());
        assert!(parse_command_tokens("claude 'unclosed").is_err());
        assert!(parse_command_tokens("claude \"unclosed").is_err());
        assert!(parse_command_tokens("claude\nrm -rf /").is_err());
        assert!(parse_command_tokens("claude\0evil").is_err());
    }

    #[test]
    fn rejects_shell_injection_payloads_in_osc7577_and_falls_back_safely() {
        let ctx = sample_ctx();
        let payloads = [
            "claude --resume sess_123; rm -rf /",
            "claude --resume $(whoami)",
            "claude --resume `id`",
            "claude --resume sess_123 | cat /etc/passwd",
            "claude --resume sess_123 && touch /tmp/pwned",
            "claude --resume sess_123 > /tmp/out",
            "/bin/sh -c 'touch /tmp/pwned'",
            "python3 -c 'import os; os.system(\"id\")'",
            "touch /tmp/pwned",
        ];

        for payload in payloads {
            let mut rec = sample_preserved_record("s-inj");
            rec.osc7577_hint = Some(Osc7577Hint {
                cwd: Some("/workspace/root/sub".into()),
                argv: None,
                resume_cmd: Some(payload.into()),
                agent: Some("claude".into()),
                session_hash: None,
                preserve_hint: Some(true),
                authenticated: false,
                received_at_ms: 210,
            });

            let decision = validate_recovery_plan_with(
                &rec,
                &ctx,
                |d| d == "/workspace/root/sub",
                |bin| bin == "/bin/zsh" || bin == "claude" || bin == "/bin/sh",
                |_| false,
            );

            match decision {
                RecoveryDecision::Recover(plan) => {
                    assert_eq!(
                        plan.source,
                        RecoverySource::ShellFallback,
                        "payload={payload:?} must fall back to safe shell"
                    );
                    assert_eq!(plan.command, vec!["/bin/zsh"]);
                    assert!(
                        plan.warnings.iter().any(|w| w.contains("rejected")),
                        "expected rejection warning for {payload:?}, got {:?}",
                        plan.warnings
                    );
                }
                other => panic!("expected safe fallback for {payload:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn accepts_builtin_agent_resume_and_mac_authenticated_osc7577() {
        let ctx = sample_ctx();

        // 1. Built-in adapter native resume from OSC 7577 without MAC.
        let mut rec = sample_preserved_record("s-claude");
        rec.osc7577_hint = Some(Osc7577Hint {
            cwd: Some("/workspace/root/sub".into()),
            argv: None,
            resume_cmd: Some("claude --resume sess_abc12345".into()),
            agent: Some("claude".into()),
            session_hash: None,
            preserve_hint: None,
            authenticated: false,
            received_at_ms: 210,
        });
        let dec = validate_recovery_plan_with(
            &rec,
            &ctx,
            |d| d == "/workspace/root/sub",
            |bin| bin == "claude" || bin == "/bin/zsh",
            |_| false,
        );
        match dec {
            RecoveryDecision::Recover(plan) => {
                assert_eq!(plan.source, RecoverySource::Osc7577);
                assert_eq!(plan.command, vec!["claude", "--resume", "sess_abc12345"]);
                assert!(plan.warnings.is_empty());
            }
            other => panic!("expected trusted Osc7577 plan, got {other:?}"),
        }

        // 2. MAC-authenticated non-shell tool argv (e.g. nvim -S Session.vim).
        let mut rec_mac = sample_preserved_record("s-nvim");
        rec_mac.osc7577_hint = Some(Osc7577Hint {
            cwd: Some("/workspace/root/sub".into()),
            argv: Some(vec!["nvim".into(), "-S".into(), "Session.vim".into()]),
            resume_cmd: None,
            agent: None,
            session_hash: None,
            preserve_hint: None,
            authenticated: true,
            received_at_ms: 210,
        });
        let dec_mac = validate_recovery_plan_with(
            &rec_mac,
            &ctx,
            |d| d == "/workspace/root/sub",
            |bin| bin == "nvim" || bin == "/bin/zsh",
            |_| false,
        );
        match dec_mac {
            RecoveryDecision::Recover(plan) => {
                assert_eq!(plan.source, RecoverySource::Osc7577);
                assert_eq!(plan.command, vec!["nvim", "-S", "Session.vim"]);
            }
            other => panic!("expected authenticated Osc7577 plan, got {other:?}"),
        }

        // 3. Same nvim argv WITHOUT MAC is rejected safely!
        rec_mac.osc7577_hint.as_mut().unwrap().authenticated = false;
        let dec_unauth = validate_recovery_plan_with(
            &rec_mac,
            &ctx,
            |d| d == "/workspace/root/sub",
            |bin| bin == "nvim" || bin == "/bin/zsh",
            |_| false,
        );
        match dec_unauth {
            RecoveryDecision::Recover(plan) => {
                assert_eq!(plan.source, RecoverySource::ShellFallback);
                assert!(
                    plan.warnings
                        .iter()
                        .any(|w| w.contains("missing valid OSC7577_TOKEN MAC"))
                );
            }
            other => panic!("expected safe fallback, got {other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_user_explicit_resume_command() {
        let ctx = sample_ctx();
        let mut rec = sample_preserved_record("s-bad-user");
        rec.recovery_command = Some("/nonexistent/missing-binary --resume".into());

        let dec = validate_recovery_plan_with(
            &rec,
            &ctx,
            |d| d == "/workspace/root/sub",
            |bin| bin == "/bin/zsh",
            |_| false,
        );
        match dec {
            RecoveryDecision::Skip {
                reason,
                detail,
                warnings,
            } => {
                assert_eq!(reason, RecoverySkipReason::InvalidCommand);
                assert!(detail.contains("/nonexistent/missing-binary"), "{detail}");
                assert!(!warnings.is_empty());
            }
            other => panic!("expected InvalidCommand skip, got {other:?}"),
        }
    }

    #[test]
    fn falls_back_safely_when_last_cwd_is_deleted() {
        let ctx = sample_ctx();
        let rec = sample_preserved_record("s-stale");

        // last_cwd deleted, original cwd exists -> fall back to original cwd with warning.
        let dec = validate_recovery_plan_with(
            &rec,
            &ctx,
            |d| d == "/workspace/root" || d == "/Users/dev",
            |bin| bin == "/bin/zsh",
            |_| false,
        );
        match dec {
            RecoveryDecision::Recover(plan) => {
                assert_eq!(plan.cwd, "/workspace/root");
                assert_eq!(plan.original_cwd.as_deref(), Some("/workspace/root/sub"));
                assert!(
                    plan.warnings
                        .iter()
                        .any(|w| w.contains("/workspace/root/sub") && w.contains("/workspace/root"))
                );
            }
            other => panic!("expected fallback Recover, got {other:?}"),
        }

        // Both last_cwd and original cwd deleted -> fall back to $HOME.
        let dec2 = validate_recovery_plan_with(
            &rec,
            &ctx,
            |d| d == "/Users/dev",
            |bin| bin == "/bin/zsh",
            |_| false,
        );
        match dec2 {
            RecoveryDecision::Recover(plan) => {
                assert_eq!(plan.cwd, "/Users/dev");
                assert_eq!(plan.original_cwd.as_deref(), Some("/workspace/root/sub"));
            }
            other => panic!("expected HOME fallback Recover, got {other:?}"),
        }
    }

    #[test]
    fn excludes_manual_kill_unpreserved_clean_exit_and_duplicates() {
        let mut ctx = sample_ctx();

        // Not preserved
        let mut rec = sample_preserved_record("s1");
        rec.preserved = false;
        assert!(matches!(
            validate_recovery_plan_with(&rec, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::NotPreserved,
                ..
            }
        ));

        // Manually terminated (excluded even when include_exited = true!)
        let mut killed = sample_preserved_record("s2");
        killed.manual_terminated = true;
        ctx.include_exited = true;
        assert!(matches!(
            validate_recovery_plan_with(&killed, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::ManuallyTerminated,
                ..
            }
        ));
        ctx.include_exited = false;

        // Exited cleanly before shutdown
        let mut clean = sample_preserved_record("s3");
        clean.interrupted_by_daemon = false;
        clean.exited_cleanly = true;
        assert!(matches!(
            validate_recovery_plan_with(&clean, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::ExitedCleanly,
                ..
            }
        ));
        // Explicitly allowed when include_exited = true
        ctx.include_exited = true;
        assert!(matches!(
            validate_recovery_plan_with(&clean, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Recover(_)
        ));
        ctx.include_exited = false;

        // Already running (duplicate-start protection)
        let dup = sample_preserved_record("s4");
        ctx.active_recovered_sources.insert(SessionId::new("s4"));
        assert!(matches!(
            validate_recovery_plan_with(&dup, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::AlreadyRunning,
                ..
            }
        ));

        // Superseded across multiple restarts
        let mut ancestor = sample_preserved_record("s5");
        ancestor.recovered_into_session_id = Some(SessionId::new("s6"));
        assert!(matches!(
            validate_recovery_plan_with(&ancestor, &ctx, |_| true, |_| true, |_| false),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::AlreadyRecovered,
                ..
            }
        ));

        // Owner daemon still alive
        let owned = sample_preserved_record("s7");
        assert!(matches!(
            validate_recovery_plan_with(&owned, &ctx, |_| true, |_| true, |pid| pid == 1111),
            RecoveryDecision::Skip {
                reason: RecoverySkipReason::OwnerAlive,
                ..
            }
        ));
    }

    #[test]
    fn recovery_store_reconciles_crashed_records_and_preserves_live_other_daemon() {
        let tmp = TempDir::new("wells-rec-test");
        let (store1, rec1) =
            RecoveryStore::open_with_owner(tmp.path(), 100, 1001, |_| false).expect("open 1");
        assert_eq!(rec1, 0);

        let mut crashed = sample_preserved_record("crashed1");
        crashed.interrupted_by_daemon = false;
        crashed.daemon_pid = Some(1001);
        store1.register_spawn(crashed).expect("register crashed");

        let mut other = sample_preserved_record("otherlive");
        other.interrupted_by_daemon = false;
        other.daemon_pid = Some(2002);
        store1.register_spawn(other).expect("register other");

        // New daemon (pid 3003) opens store: pid 1001 is dead, pid 2002 is alive.
        let (store2, reconciled) =
            RecoveryStore::open_with_owner(tmp.path(), 500, 3003, |pid| pid == 2002)
                .expect("open 2");
        assert_eq!(reconciled, 1);

        let scan = store2.scan().expect("scan");
        let rec_crashed = scan
            .records
            .iter()
            .find(|r| r.session_id.as_str() == "crashed1")
            .expect("crashed1");
        assert!(rec_crashed.interrupted_by_daemon);

        let rec_other = scan
            .records
            .iter()
            .find(|r| r.session_id.as_str() == "otherlive")
            .expect("otherlive");
        assert!(!rec_other.interrupted_by_daemon);
    }
}

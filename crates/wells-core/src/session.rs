//! macOS PTY session lifecycle manager, target resolution, and process-group cleanup.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use tokio::sync::Notify;
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, JsonRpcError, ProcessState,
    SessionGetResult, SessionId, SessionInfo, SessionKillParams, SessionKillResult,
    SessionListParams, SessionListResult, SessionReadParams, SessionReadResult,
    SessionRemoveParams, SessionRemoveResult, SessionSpawnParams, SessionSpawnResult,
};

/// Default grace period (in milliseconds) between `SIGTERM` and `SIGKILL` escalation.
pub const DEFAULT_KILL_GRACE_MS: u64 = 2_000;

/// Default capacity (in bytes) of each session's raw PTY output ring buffer (256 KiB).
pub const RAW_RING_BUFFER_CAPACITY: usize = 256 * 1024;

const READER_EOF_DRAIN_TIMEOUT: Duration = Duration::from_millis(200);
const SIGKILL_REAP_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACEFUL_MS: u64 = 1_000;

static SESSION_ID_COUNTER: AtomicU64 = AtomicU64::new(1);
static SESSION_SEQ_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Bounded FIFO ring buffer storing raw PTY output bytes for a session.
#[derive(Debug, Clone)]
pub struct RawRingBuffer {
    buf: VecDeque<u8>,
    capacity: usize,
    truncated: bool,
}

impl RawRingBuffer {
    /// Creates a new empty ring buffer with the specified maximum byte capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(64 * 1024)),
            capacity,
            truncated: false,
        }
    }

    /// Appends `bytes` to the buffer, evicting oldest bytes if capacity would be exceeded.
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.capacity == 0 {
            self.truncated = true;
            return;
        }
        if bytes.len() >= self.capacity {
            self.buf.clear();
            let start = bytes.len() - self.capacity;
            self.buf.extend(&bytes[start..]);
            self.truncated = true;
            return;
        }

        let new_len = self.buf.len() + bytes.len();
        if new_len > self.capacity {
            let to_drop = new_len - self.capacity;
            self.buf.drain(..to_drop);
            self.truncated = true;
        }
        self.buf.extend(bytes);
    }

    /// Returns a contiguous copy of the buffered bytes along with whether older bytes were dropped.
    pub fn snapshot(&self) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(self.buf.len());
        let (front, back) = self.buf.as_slices();
        out.extend_from_slice(front);
        out.extend_from_slice(back);
        (out, self.truncated)
    }

    /// Returns the number of bytes currently buffered.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Returns `true` if the buffer contains no bytes.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Returns `true` if older bytes have been evicted due to capacity limits.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Returns the maximum byte capacity of the ring buffer.
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Live PTY master handles held while a session process is active.
///
/// Retained in an `Option` so F04/F07 can write/resize while running, and dropped once the
/// child exits and the reader drains so exited sessions do not consume macOS `/dev/ttys*` slots.
struct PtyHandles {
    _master: Box<dyn MasterPty + Send>,
    _writer: Box<dyn Write + Send>,
}

struct SessionMutableState {
    cols: u16,
    rows: u16,
    process: ProcessState,
    status: AgentStatus,
}

struct SessionEntry {
    id: SessionId,
    name: Option<String>,
    command: Vec<String>,
    cwd: String,
    created_at_ms: u64,
    created_seq: u64,
    pgid: u32,
    state: Mutex<SessionMutableState>,
    pty: Mutex<Option<PtyHandles>>,
    output: Arc<Mutex<RawRingBuffer>>,
    exit_notify: Arc<Notify>,
}

impl SessionEntry {
    fn snapshot_info(&self) -> SessionInfo {
        let guard = self.state.lock().expect("session state mutex poisoned");
        SessionInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            cols: guard.cols,
            rows: guard.rows,
            created_at_ms: self.created_at_ms,
            process: guard.process.clone(),
            status: guard.status.clone(),
        }
    }

    fn is_exited(&self) -> bool {
        let guard = self.state.lock().expect("session state mutex poisoned");
        guard.process.is_exited()
    }

    fn is_fully_terminated(&self) -> bool {
        self.is_exited() && !is_process_group_alive(self.pgid)
    }
}

/// Registry and lifecycle manager for persistent macOS PTY sessions inside the daemon.
pub struct SessionManager {
    socket_path: PathBuf,
    sessions: Mutex<HashMap<SessionId, Arc<SessionEntry>>>,
}

impl SessionManager {
    /// Creates an empty [`SessionManager`] bound to the given daemon Unix socket path.
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `(total_session_count, running_session_count)`.
    pub fn counts(&self) -> (usize, usize) {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let total = guard.len();
        let running = guard.values().filter(|entry| !entry.is_exited()).count();
        (total, running)
    }

    /// Resolves `target` by exact name, exact ID, or unique ID prefix.
    pub fn resolve_target(&self, target: &str) -> Result<SessionId, JsonRpcError> {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        resolve_target_in(
            guard
                .values()
                .map(|entry| (&entry.id, entry.name.as_deref())),
            target,
        )
    }

    /// Spawns a new managed macOS PTY session and registers it in the daemon.
    ///
    /// Duplicate session names are rejected across all stored sessions (running or exited)
    /// until the prior session is removed via `session.remove`, keeping name lookup unambiguous.
    pub fn spawn(&self, params: SessionSpawnParams) -> Result<SessionSpawnResult, JsonRpcError> {
        let cols = params.cols.unwrap_or(DEFAULT_COLS);
        let rows = params.rows.unwrap_or(DEFAULT_ROWS);
        if cols == 0 || rows == 0 {
            return Err(JsonRpcError::invalid_params(format!(
                "terminal dimensions must be non-zero (got {cols}x{rows})"
            )));
        }

        let name = match params.name {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(JsonRpcError::invalid_params(
                        "session name must not be empty",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let command = resolve_command(params.command)?;
        let cwd = resolve_cwd(params.cwd.as_deref())?;

        // Reserve a unique session ID and validate duplicate session name before spawning OS PTY.
        let id = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            if let Some(ref requested_name) = name
                && guard
                    .values()
                    .any(|entry| entry.name.as_deref() == Some(requested_name.as_str()))
            {
                return Err(JsonRpcError::duplicate_session_name(requested_name));
            }
            generate_unique_session_id(&guard)
        };

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| JsonRpcError::internal_error(format!("failed to open PTY: {err}")))?;

        let mut cmd = CommandBuilder::new(&command[0]);
        if command.len() > 1 {
            cmd.args(&command[1..]);
        }
        cmd.cwd(&cwd);

        // Inject wells runtime variables and standard terminal capabilities.
        cmd.env("WELLS_SESSION_ID", id.as_str());
        if let Some(ref session_name) = name {
            cmd.env("WELLS_SESSION_NAME", session_name);
        } else {
            cmd.env_remove("WELLS_SESSION_NAME");
        }
        cmd.env("WELLS_SOCKET", self.socket_path.to_string_lossy().as_ref());
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        // User-supplied environment overrides take precedence.
        for (k, v) in &params.env {
            cmd.env(k, v);
        }

        let mut child = pair.slave.spawn_command(cmd).map_err(|err| {
            JsonRpcError::internal_error(format!("failed to spawn command {:?}: {err}", command[0]))
        })?;
        // Drop slave end immediately in the daemon so EOF is delivered as soon as the child exits.
        drop(pair.slave);

        let pid = child.process_id().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            JsonRpcError::internal_error("spawned PTY child did not report a PID")
        })?;

        let mut reader = pair.master.try_clone_reader().map_err(|err| {
            let _ = child.kill();
            let _ = child.wait();
            JsonRpcError::internal_error(format!("failed to clone PTY reader: {err}"))
        })?;
        let writer = pair.master.take_writer().map_err(|err| {
            let _ = child.kill();
            let _ = child.wait();
            JsonRpcError::internal_error(format!("failed to take PTY writer: {err}"))
        })?;

        let now_ms = current_unix_ms();
        let created_seq = SESSION_SEQ_COUNTER.fetch_add(1, Ordering::Relaxed);
        let output = Arc::new(Mutex::new(RawRingBuffer::new(RAW_RING_BUFFER_CAPACITY)));
        let exit_notify = Arc::new(Notify::new());

        let entry = Arc::new(SessionEntry {
            id: id.clone(),
            name: name.clone(),
            command,
            cwd,
            created_at_ms: now_ms,
            created_seq,
            pgid: pid,
            state: Mutex::new(SessionMutableState {
                cols,
                rows,
                process: ProcessState::Running { pid },
                status: AgentStatus {
                    state: AgentState::Idle,
                    app: None,
                    message: None,
                    updated_at_ms: now_ms,
                },
            }),
            pty: Mutex::new(Some(PtyHandles {
                _master: pair.master,
                _writer: writer,
            })),
            output: Arc::clone(&output),
            exit_notify: Arc::clone(&exit_notify),
        });

        // Re-check duplicate name atomically when inserting in case of concurrent spawns.
        {
            let mut guard = self.sessions.lock().expect("sessions mutex poisoned");
            if let Some(ref requested_name) = name
                && guard
                    .values()
                    .any(|existing| existing.name.as_deref() == Some(requested_name.as_str()))
            {
                send_signal_to_pgid(pid, libc::SIGKILL);
                let _ = child.wait();
                return Err(JsonRpcError::duplicate_session_name(requested_name));
            }
            guard.insert(id.clone(), Arc::clone(&entry));
        }

        let reader_done = Arc::new((Mutex::new(false), Condvar::new()));

        // Dedicated blocking reader thread continuously drains the PTY master so the child
        // can never stall on a full macOS kernel PTY buffer.
        let reader_output = Arc::clone(&output);
        let reader_done_signal = Arc::clone(&reader_done);
        let _ = std::thread::Builder::new()
            .name(format!("wells-pty-read-{}", id.as_str()))
            .spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Ok(mut buf) = reader_output.lock() {
                                buf.push(&chunk[..n]);
                            }
                        }
                        Err(_) => break,
                    }
                }
                let (lock, cvar) = &*reader_done_signal;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            });

        // Dedicated blocking waiter thread reaps the child and records exit status.
        let waiter_entry = Arc::clone(&entry);
        let waiter_reader_done = Arc::clone(&reader_done);
        let _ = std::thread::Builder::new()
            .name(format!("wells-pty-wait-{}", id.as_str()))
            .spawn(move || {
                let (exit_code, signal) = match child.wait() {
                    Ok(status) => extract_exit_status(&status),
                    Err(_) => (None, None),
                };

                // Wait briefly for the reader thread to drain trailing output after child exit
                // so fast commands (`echo hi; exit 42`) never race with `Exited` observation.
                let (lock, cvar) = &*waiter_reader_done;
                if let Ok(mut done) = lock.lock() {
                    let deadline = Instant::now() + READER_EOF_DRAIN_TIMEOUT;
                    while !*done {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let (next, _) = cvar
                            .wait_timeout(done, deadline - now)
                            .expect("reader_done condvar wait failed");
                        done = next;
                    }
                }

                let exited_at_ms = current_unix_ms();
                if let Ok(mut state) = waiter_entry.state.lock() {
                    state.process = ProcessState::Exited {
                        exit_code,
                        signal,
                        exited_at_ms,
                    };
                }
                // Release PTY master/writer FDs now that the child has exited and output drained.
                if let Ok(mut pty_guard) = waiter_entry.pty.lock() {
                    *pty_guard = None;
                }
                waiter_entry.exit_notify.notify_waiters();
            });

        Ok(SessionSpawnResult {
            session: entry.snapshot_info(),
        })
    }

    /// Lists managed sessions sorted deterministically by creation order.
    pub fn list(&self, params: SessionListParams) -> SessionListResult {
        let entries: Vec<Arc<SessionEntry>> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard.values().cloned().collect()
        };

        let mut ordered: Vec<(u64, SessionInfo)> = entries
            .into_iter()
            .filter_map(|entry| {
                let info = entry.snapshot_info();
                if !params.include_exited && info.process.is_exited() {
                    None
                } else {
                    Some((entry.created_seq, info))
                }
            })
            .collect();
        ordered.sort_by_key(|(seq, _)| *seq);

        SessionListResult {
            sessions: ordered.into_iter().map(|(_, info)| info).collect(),
        }
    }

    /// Retrieves metadata for a single session by name, ID, or unique ID prefix.
    pub fn get(&self, target: &str) -> Result<SessionGetResult, JsonRpcError> {
        let entry = self.lookup_entry(target)?;
        Ok(SessionGetResult {
            session: entry.snapshot_info(),
        })
    }

    /// Reads captured output from the session's raw ring buffer.
    ///
    /// Note: F04 upgrades non-raw reads to full `vt100` rendered screen + scrollback.
    pub fn read(&self, params: SessionReadParams) -> Result<SessionReadResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        let info = entry.snapshot_info();
        let (bytes, mut truncated) = {
            let buf = entry.output.lock().expect("session output mutex poisoned");
            buf.snapshot()
        };

        let raw_text = String::from_utf8_lossy(&bytes).into_owned();
        let content = match params.lines {
            Some(max_lines) => {
                let (sliced, line_truncated) = tail_lines(&raw_text, max_lines);
                truncated |= line_truncated;
                sliced
            }
            None => raw_text,
        };

        Ok(SessionReadResult {
            session_id: info.id,
            raw: true,
            content,
            cols: info.cols,
            rows: info.rows,
            truncated,
        })
    }

    /// Terminates a running session's process group via `SIGTERM` -> grace -> `SIGKILL`.
    ///
    /// Returns [`wells_protocol::error_code::SESSION_ALREADY_EXITED`] (`-32003`) if the session
    /// has already exited.
    pub async fn kill(&self, params: SessionKillParams) -> Result<SessionKillResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        if entry.is_exited() && !is_process_group_alive(entry.pgid) {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        let grace_ms = params.grace_ms.unwrap_or(DEFAULT_KILL_GRACE_MS);
        let escalated_sigkill = terminate_entry(&entry, grace_ms, params.force).await;

        Ok(SessionKillResult {
            session: entry.snapshot_info(),
            escalated_sigkill,
        })
    }

    /// Removes an exited session from the registry (or kills first when `force` is `true`).
    pub async fn remove(
        &self,
        params: SessionRemoveParams,
    ) -> Result<SessionRemoveResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        if !entry.is_fully_terminated() {
            if !params.force {
                return Err(JsonRpcError::invalid_state(format!(
                    "cannot remove running session {}; kill it first or pass force=true",
                    entry.id
                )));
            }
            let _ = terminate_entry(&entry, DEFAULT_KILL_GRACE_MS, false).await;
        }

        let removed = {
            let mut guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard.remove(&entry.id).is_some()
        };
        if !removed {
            return Err(JsonRpcError::session_not_found(&params.target));
        }

        Ok(SessionRemoveResult {
            session_id: entry.id.clone(),
            removed: true,
        })
    }

    /// Terminates all active session process groups cleanly during daemon shutdown.
    ///
    /// Sends `SIGTERM` to all live process groups concurrently, waits up to the grace window,
    /// and escalates any stubborn process groups to `SIGKILL` so zero orphan children survive.
    pub async fn shutdown_all(&self, force: bool) {
        let active: Vec<Arc<SessionEntry>> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard
                .values()
                .filter(|entry| !entry.is_fully_terminated())
                .cloned()
                .collect()
        };

        if active.is_empty() {
            return;
        }

        if force {
            for entry in &active {
                send_signal_to_pgid(entry.pgid, libc::SIGKILL);
            }
        } else {
            for entry in &active {
                send_signal_to_pgid(entry.pgid, libc::SIGTERM);
            }

            let grace_deadline = Instant::now() + Duration::from_millis(SHUTDOWN_GRACEFUL_MS);
            while Instant::now() < grace_deadline {
                if active.iter().all(|entry| entry.is_fully_terminated()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }

            for entry in &active {
                if !entry.is_fully_terminated() {
                    send_signal_to_pgid(entry.pgid, libc::SIGKILL);
                }
            }
        }

        let kill_deadline = Instant::now() + SIGKILL_REAP_TIMEOUT;
        while Instant::now() < kill_deadline {
            if active.iter().all(|entry| entry.is_fully_terminated()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn lookup_entry(&self, target: &str) -> Result<Arc<SessionEntry>, JsonRpcError> {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let id = resolve_target_in(
            guard
                .values()
                .map(|entry| (&entry.id, entry.name.as_deref())),
            target,
        )?;
        guard
            .get(&id)
            .cloned()
            .ok_or_else(|| JsonRpcError::session_not_found(target))
    }
}

/// Pure target resolver implementing the `wells` lookup priority:
/// 1. Exact `name` match
/// 2. Exact `id` match
/// 3. Unique `id` prefix match (`-32006` on ambiguity, `-32001` on miss)
pub fn resolve_target_in<'a>(
    sessions: impl IntoIterator<Item = (&'a SessionId, Option<&'a str>)>,
    target: &str,
) -> Result<SessionId, JsonRpcError> {
    if target.is_empty() {
        return Err(JsonRpcError::session_not_found(target));
    }

    let items: Vec<(&'a SessionId, Option<&'a str>)> = sessions.into_iter().collect();

    // 1. Exact name match
    if let Some((id, _)) = items.iter().find(|(_, name)| *name == Some(target)) {
        return Ok((*id).clone());
    }

    // 2. Exact ID match
    if let Some((id, _)) = items.iter().find(|(id, _)| id.as_str() == target) {
        return Ok((*id).clone());
    }

    // 3. Unique ID prefix match
    let mut prefix_matches: Vec<SessionId> = items
        .iter()
        .filter(|(id, _)| id.as_str().starts_with(target))
        .map(|(id, _)| (*id).clone())
        .collect();
    prefix_matches.sort();

    match prefix_matches.len() {
        0 => Err(JsonRpcError::session_not_found(target)),
        1 => Ok(prefix_matches.remove(0)),
        _ => Err(JsonRpcError::ambiguous_target(
            target,
            prefix_matches.into_iter().map(|id| id.0).collect(),
        )),
    }
}

/// Returns `true` if any process in process group `pgid` still exists (`kill(-pgid, 0)`).
pub fn is_process_group_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    // SAFETY: `kill(-pgid, 0)` only checks process-group existence and delivers no signal.
    let rc = unsafe { libc::kill(-(pgid as libc::pid_t), 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

fn send_signal_to_pgid(pgid: u32, sig: libc::c_int) {
    if pgid == 0 {
        return;
    }
    // SAFETY: Each managed PTY child runs in its own session/process group (`setsid`),
    // so signaling `-pgid` targets only that session's process tree.
    let _ = unsafe { libc::kill(-(pgid as libc::pid_t), sig) };
}

async fn terminate_entry(entry: &SessionEntry, grace_ms: u64, force: bool) -> bool {
    let mut escalated_sigkill = false;

    if force {
        send_signal_to_pgid(entry.pgid, libc::SIGKILL);
        escalated_sigkill = true;
    } else {
        send_signal_to_pgid(entry.pgid, libc::SIGTERM);
        let grace_deadline = Instant::now() + Duration::from_millis(grace_ms);
        while !entry.is_fully_terminated() {
            let now = Instant::now();
            if now >= grace_deadline {
                break;
            }
            let wait_slice = (grace_deadline - now).min(Duration::from_millis(15));
            tokio::select! {
                _ = entry.exit_notify.notified() => {}
                _ = tokio::time::sleep(wait_slice) => {}
            }
        }

        if !entry.is_fully_terminated() {
            send_signal_to_pgid(entry.pgid, libc::SIGKILL);
            escalated_sigkill = true;
        }
    }

    let reap_deadline = Instant::now() + SIGKILL_REAP_TIMEOUT;
    while !entry.is_fully_terminated() {
        let now = Instant::now();
        if now >= reap_deadline {
            break;
        }
        let wait_slice = (reap_deadline - now).min(Duration::from_millis(15));
        tokio::select! {
            _ = entry.exit_notify.notified() => {}
            _ = tokio::time::sleep(wait_slice) => {}
        }
    }

    escalated_sigkill
}

fn resolve_command(command: Vec<String>) -> Result<Vec<String>, JsonRpcError> {
    if command.is_empty() {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/bin/zsh".to_owned());
        return Ok(vec![shell]);
    }
    if command[0].trim().is_empty() {
        return Err(JsonRpcError::invalid_params(
            "command executable must not be empty",
        ));
    }
    Ok(command)
}

fn resolve_cwd(requested: Option<&str>) -> Result<String, JsonRpcError> {
    match requested {
        Some(dir) => {
            let path = Path::new(dir);
            if !path.is_dir() {
                return Err(JsonRpcError::invalid_params(format!(
                    "working directory does not exist or is not a directory: {dir:?}"
                )));
            }
            Ok(dir.to_owned())
        }
        None => {
            let fallback = std::env::current_dir()
                .ok()
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("/"));
            Ok(fallback.to_string_lossy().into_owned())
        }
    }
}

fn generate_unique_session_id(existing: &HashMap<SessionId, Arc<SessionEntry>>) -> SessionId {
    loop {
        let candidate = generate_session_id();
        if !existing.contains_key(&candidate) {
            return candidate;
        }
    }
}

fn generate_session_id() -> SessionId {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = SESSION_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());

    // SplitMix64 mixing across time, monotonic counter, and PID for well-distributed 8-hex IDs.
    let mut x = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ pid.rotate_left(17);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;

    SessionId::new(format!("{:08x}", (x as u32)))
}

fn extract_exit_status(status: &ExitStatus) -> (Option<i32>, Option<String>) {
    let rendered = status.to_string();
    if let Some(sig) = rendered.strip_prefix("Terminated by ") {
        (None, Some(sig.to_owned()))
    } else {
        (Some(status.exit_code() as i32), None)
    }
}

fn tail_lines(text: &str, max_lines: usize) -> (String, bool) {
    if max_lines == 0 {
        return (String::new(), !text.is_empty());
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        (text.to_owned(), false)
    } else {
        let start = lines.len() - max_lines;
        let mut out = lines[start..].join("\n");
        if text.ends_with('\n') {
            out.push('\n');
        }
        (out, true)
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
    use wells_protocol::error_code;

    use super::*;

    #[test]
    fn resolve_target_exact_name_exact_id_unique_prefix_ambiguous_and_not_found() {
        let id1 = SessionId::new("ab120001");
        let id2 = SessionId::new("ab129999");
        let id3 = SessionId::new("cd340001");
        // Deliberately name a session with a string that is also another session's ID prefix
        // to verify exact name takes precedence over ID prefix.
        let sessions = [(&id1, Some("worker-1")), (&id2, Some("cd34")), (&id3, None)];

        // 1. Exact name match
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "worker-1").expect("exact name"),
            id1
        );
        // Exact name beats ID prefix of id3
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "cd34").expect("name beats prefix"),
            id2
        );

        // 2. Exact ID match
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "ab120001").expect("exact id"),
            id1
        );
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "cd340001").expect("exact id unnamed"),
            id3
        );

        // 3. Unique ID prefix match
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "ab120").expect("unique prefix"),
            id1
        );
        assert_eq!(
            resolve_target_in(sessions.iter().copied(), "cd340").expect("unique prefix"),
            id3
        );

        // 4. Ambiguous ID prefix -> -32006 with sorted matches
        let ambig = resolve_target_in(sessions.iter().copied(), "ab12")
            .expect_err("ambiguous prefix must error");
        assert_eq!(ambig.code, error_code::AMBIGUOUS_TARGET);
        let matches = ambig
            .data
            .as_ref()
            .and_then(|d| d.get("matches"))
            .and_then(|m| m.as_array())
            .expect("ambiguous error must include matches");
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].as_str(), Some("ab120001"));
        assert_eq!(matches[1].as_str(), Some("ab129999"));

        // 5. Not found -> -32001 (including empty string)
        let missing = resolve_target_in(sessions.iter().copied(), "zzz")
            .expect_err("unknown target must error");
        assert_eq!(missing.code, error_code::SESSION_NOT_FOUND);

        let empty =
            resolve_target_in(sessions.iter().copied(), "").expect_err("empty target must error");
        assert_eq!(empty.code, error_code::SESSION_NOT_FOUND);
    }

    #[test]
    fn duplicate_session_name_is_rejected() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-dup.sock"));
        let existing_id = SessionId::new("11223344");
        let now_ms = current_unix_ms();
        let entry = Arc::new(SessionEntry {
            id: existing_id.clone(),
            name: Some("worker".to_owned()),
            command: vec!["/bin/true".to_owned()],
            cwd: "/tmp".to_owned(),
            created_at_ms: now_ms,
            created_seq: 1,
            pgid: 0,
            state: Mutex::new(SessionMutableState {
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                process: ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: now_ms,
                },
                status: AgentStatus::default(),
            }),
            pty: Mutex::new(None),
            output: Arc::new(Mutex::new(RawRingBuffer::new(1024))),
            exit_notify: Arc::new(Notify::new()),
        });
        mgr.sessions
            .lock()
            .expect("lock")
            .insert(existing_id, entry);

        // Rejects duplicate name before spawning any OS process.
        let err = mgr
            .spawn(SessionSpawnParams {
                name: Some("worker".to_owned()),
                command: vec!["/bin/true".to_owned()],
                ..Default::default()
            })
            .expect_err("duplicate session name must be rejected");
        assert_eq!(err.code, error_code::DUPLICATE_SESSION_NAME);

        // Also rejects empty/whitespace-only name with INVALID_PARAMS.
        let empty_name = mgr
            .spawn(SessionSpawnParams {
                name: Some("   ".to_owned()),
                command: vec!["/bin/true".to_owned()],
                ..Default::default()
            })
            .expect_err("blank session name must be rejected");
        assert_eq!(empty_name.code, error_code::INVALID_PARAMS);

        // Rejects zero dimensions with INVALID_PARAMS.
        let bad_size = mgr
            .spawn(SessionSpawnParams {
                cols: Some(0),
                ..Default::default()
            })
            .expect_err("zero cols must be rejected");
        assert_eq!(bad_size.code, error_code::INVALID_PARAMS);

        // Rejects non-existent cwd with INVALID_PARAMS.
        let bad_cwd = mgr
            .spawn(SessionSpawnParams {
                cwd: Some("/nonexistent-wells-dir-999999".to_owned()),
                ..Default::default()
            })
            .expect_err("nonexistent cwd must be rejected");
        assert_eq!(bad_cwd.code, error_code::INVALID_PARAMS);
    }

    #[test]
    fn raw_ring_buffer_bounds_capacity_and_tracks_truncation() {
        let mut ring = RawRingBuffer::new(8);
        assert!(ring.is_empty());
        assert!(!ring.is_truncated());
        assert_eq!(ring.capacity(), 8);

        ring.push(b"hello");
        assert_eq!(ring.len(), 5);
        assert_eq!(ring.snapshot(), (b"hello".to_vec(), false));

        ring.push(b"world!");
        assert_eq!(ring.len(), 8);
        assert_eq!(ring.snapshot(), (b"loworld!".to_vec(), true));

        // Pushing a chunk larger than capacity retains the trailing `capacity` bytes.
        ring.push(b"0123456789abcdef");
        assert_eq!(ring.snapshot(), (b"89abcdef".to_vec(), true));
    }

    #[test]
    fn extract_exit_status_maps_codes_and_signals() {
        assert_eq!(
            extract_exit_status(&ExitStatus::with_exit_code(0)),
            (Some(0), None)
        );
        assert_eq!(
            extract_exit_status(&ExitStatus::with_exit_code(42)),
            (Some(42), None)
        );
        assert_eq!(
            extract_exit_status(&ExitStatus::with_signal("SIGKILL")),
            (None, Some("SIGKILL".to_owned()))
        );
    }

    #[test]
    fn tail_lines_slices_cleanly() {
        let sample = "line1\nline2\nline3\n";
        assert_eq!(tail_lines(sample, 10), (sample.to_owned(), false));
        assert_eq!(tail_lines(sample, 2), ("line2\nline3\n".to_owned(), true));
        assert_eq!(tail_lines(sample, 0), (String::new(), true));
        assert_eq!(tail_lines("", 0), (String::new(), false));
    }

    #[test]
    fn generated_session_ids_are_8_lowercase_hex_chars() {
        for _ in 0..32 {
            let id = generate_session_id();
            assert_eq!(id.as_str().len(), 8);
            assert!(
                id.as_str()
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "unexpected id format: {}",
                id
            );
        }
    }
}

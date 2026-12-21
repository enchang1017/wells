//! macOS PTY session lifecycle manager, target resolution, and process-group cleanup.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, AttentionInfo, ChildInterruptResult, ChildJobStatus,
    DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, DeliveryStatus, InterruptAction, InterruptReport,
    JsonRpcError, OutputMatchResult, ProcessState, RecoveredSessionInfo, RecoverySkipReason,
    RecoverySource, SessionAdoptParams, SessionAdoptResult, SessionAttachParams,
    SessionDeliverCancelParams, SessionDeliverCancelResult, SessionDeliverParams,
    SessionDeliverResult, SessionGetResult, SessionId, SessionInfo, SessionKillParams,
    SessionKillResult, SessionLabelParams, SessionLabelResult, SessionListParams,
    SessionListResult, SessionMeta, SessionParentNotifyParams, SessionParentNotifyResult,
    SessionPreserveParams, SessionPreserveResult, SessionQuickReplyParams, SessionQuickReplyResult,
    SessionReadParams, SessionReadResult, SessionRecoverParams, SessionRecoverResult,
    SessionRemoveParams, SessionRemoveResult, SessionReportParams, SessionReportResult,
    SessionResizeParams, SessionResizeResult, SessionSendParams, SessionSendResult,
    SessionSnapshotNotification, SessionSpawnParams, SessionSpawnResult,
    SessionSuperviseCancelParams, SessionSuperviseCancelResult, SessionSuperviseParams,
    SessionSuperviseResult, SessionUpdateMetaParams, SessionUpdateMetaResult, SessionWaitParams,
    SessionWaitResult, SkippedRecoveryInfo, SuperviseStatus, TeamRole, WaitCondition,
};

use crate::adapters::{AgentRegistry, extract_session_hash_from_line};
use crate::delivery::{
    BLOCKED_REFUSED_REASON, DEFAULT_DELIVERY_QUIET_MS, DEFAULT_DELIVERY_TIMEOUT_MS,
    DUPLICATE_IGNORED_REASON, DeliveryResolution, DeliveryState, DraftWait, QueuedDelivery,
    draft_remaining_wait, is_user_typing_draft, next_delivery_id,
};
use crate::error::CoreError;
use crate::keys::encode_send_payload;
use crate::osc_recovery::{
    ENV_OSC7577_TOKEN, OscRecoveryEvent, OscRecoveryScanner, generate_osc7577_token,
    verify_osc7577_mac,
};
use crate::osc7501::{OSC7501_PROBE_ACK, Osc7501Event, Osc7501Scanner};
use crate::persist::SessionStore;
use crate::quota::StatuslineHook;
use crate::recovery::{
    Osc7577Hint, RecoveryDecision, RecoveryRecord, RecoveryStore, RecoveryValidationContext,
    auto_recovery_disabled_from_env, is_valid_recovery_hash, parse_command_tokens,
    resolve_executable_in_path, resolve_recovery_record, validate_recovery_plan,
};
use crate::stuck::{STUCK_TRAILING_LINES, should_infer_needs_you};
use crate::supervision::{
    CompiledOutputCondition, DEFAULT_PARENT_NOTIFY_ENABLED, DEFAULT_SUPERVISE_CONDITIONS,
    ParentNotifyTarget, build_progress_report, classify_child_status, evaluate_supervision,
    extract_last_non_empty_line, extract_process_exit, next_supervision_id,
    summarize_interrupt_report,
};
use crate::team::{TeamStore, validate_team_id};
use crate::vt::TerminalScreen;
pub use crate::vt::{RAW_RING_BUFFER_CAPACITY, RawRingBuffer};

/// Default grace period (in milliseconds) between `SIGTERM` and `SIGKILL` escalation.
pub const DEFAULT_KILL_GRACE_MS: u64 = 2_000;

/// Broadcast ring buffer capacity for the daemon real-time event bus.
pub const EVENT_BUS_CAPACITY: usize = 512;

/// Broadcast ring buffer capacity for per-session live PTY attach output streams.
pub const ATTACH_OUTPUT_CAPACITY: usize = 512;

/// Default wait conditions used by `session.wait` when `params.states` is empty.
pub const DEFAULT_WAIT_CONDITIONS: [WaitCondition; 4] = [
    WaitCondition::Blocked,
    WaitCondition::Done,
    WaitCondition::Error,
    WaitCondition::Exited,
];

fn process_group_agent(pgid: i32) -> Option<AgentKind> {
    static REGISTRY: std::sync::OnceLock<AgentRegistry> = std::sync::OnceLock::new();
    let registry = REGISTRY.get_or_init(AgentRegistry::load_default);
    let mut pids = [0_i32; 256];
    let bytes = unsafe {
        libc::proc_listpids(
            2,
            pgid as u32,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as i32,
        )
    };
    if bytes <= 0 || bytes as usize >= std::mem::size_of_val(&pids) {
        return None;
    }
    let mut executables = Vec::new();
    for pid in pids[..bytes as usize / std::mem::size_of::<i32>()]
        .iter()
        .copied()
        .filter(|pid| *pid > 0)
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut _,
                std::mem::size_of_val(&info) as i32,
            )
        };
        if size != std::mem::size_of_val(&info) as i32 || info.pbi_pgid as i32 != pgid {
            continue;
        }
        let mut path = [0_i8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let path_len =
            unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if path_len <= 0 || path_len as usize >= path.len() {
            continue;
        }
        let executable = unsafe { std::ffi::CStr::from_ptr(path.as_ptr()) }.to_string_lossy();
        executables.push(PathBuf::from(executable.as_ref()));
    }
    classify_process_group(&executables, registry)
}

fn classify_process_group(executables: &[PathBuf], registry: &AgentRegistry) -> Option<AgentKind> {
    let mut matched = None;
    for executable in executables {
        let Some(kind) = detect_agent_executable(executable, registry) else {
            // Shells, wrappers, and unrelated helpers may share a process group. They should not
            // hide a recognized agent that appears later in the bounded PID scan.
            continue;
        };
        if matched.as_ref().is_some_and(|prior| prior != &kind) {
            return None;
        }
        matched = Some(kind);
    }
    matched
}

fn detect_agent_executable(executable: &Path, registry: &AgentRegistry) -> Option<AgentKind> {
    let basename = executable.file_name()?.to_string_lossy();
    for adapter in registry
        .list()
        .iter()
        .filter(|adapter| adapter.kind != AgentKind::Shell)
    {
        let matches_registered_path = std::iter::once(&adapter.cli_binary)
            .chain(adapter.detect_binaries.iter())
            .any(|binary| {
                let registered = Path::new(binary);
                (registered.is_absolute() || registered.components().count() > 1)
                    && registered == executable
            });
        if matches_registered_path || adapter.matches_binary(&basename) {
            return Some(adapter.kind.clone());
        }
    }
    if is_managed_claude_version(executable)
        && registry
            .list()
            .iter()
            .any(|adapter| adapter.kind == AgentKind::Claude)
    {
        return Some(AgentKind::Claude);
    }
    None
}

fn is_managed_claude_version(path: &Path) -> bool {
    let Some(version) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    path.parent().is_some_and(|parent| {
        parent.ends_with(".local/share/claude/versions") && is_numeric_release_version(version)
    })
}

fn is_numeric_release_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && [major, minor, patch].iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
        })
}

#[cfg(test)]
mod foreground_tests {
    use super::*;
    use crate::adapters::AgentAdapterOverride;

    #[test]
    fn foreground_pgid_validation_and_adapter_resolution_are_conservative() {
        assert_eq!(process_group_agent(-1), None);
        assert_eq!(
            AgentRegistry::builtin().detect_from_command(&["claude".into()]),
            AgentKind::Claude
        );
        assert_eq!(
            AgentRegistry::builtin().detect_from_command(&["zsh".into()]),
            AgentKind::Shell
        );
    }

    #[test]
    fn process_group_without_agent_returns_unknown() {
        assert_eq!(process_group_agent(i32::MAX), None);
    }

    #[test]
    fn process_group_ignores_unknown_helpers_and_rejects_multiple_agents() {
        let registry = AgentRegistry::builtin();
        assert_eq!(
            classify_process_group(
                &[
                    PathBuf::from("/usr/bin/unknown-wrapper"),
                    PathBuf::from("/usr/local/bin/claude"),
                ],
                &registry,
            ),
            Some(AgentKind::Claude)
        );
        assert_eq!(
            classify_process_group(
                &[
                    PathBuf::from("/usr/local/bin/claude"),
                    PathBuf::from("/usr/local/bin/codex"),
                ],
                &registry,
            ),
            None,
            "multiple distinct agents in one observed group are ambiguous"
        );
        assert_eq!(
            classify_process_group(
                &[
                    PathBuf::from("/usr/local/bin/claude"),
                    PathBuf::from("/opt/tools/claude-code"),
                ],
                &registry,
            ),
            Some(AgentKind::Claude),
            "multiple processes for the same registered agent remain unambiguous"
        );
    }

    #[test]
    fn claude_managed_version_paths_are_strict_and_support_prior_versions() {
        let registry = AgentRegistry::builtin();
        for version in ["2.1.345", "1.0.0"] {
            let path = PathBuf::from(format!(
                "/Users/test/.local/share/claude/versions/{version}"
            ));
            assert_eq!(
                detect_agent_executable(&path, &registry),
                Some(AgentKind::Claude)
            );
        }
        for path in [
            "/Users/test/.local/share/claude/versions/not-a-version",
            "/Users/test/.local/share/claude/versions/2.1.345-rc.2",
            "/Users/test/.local/share/claude/versions/02.1.345",
            "/tmp/claude/versions/2.1.345",
            "/opt/claude-2.1.345",
        ] {
            assert_eq!(
                detect_agent_executable(Path::new(path), &registry),
                None,
                "{path}"
            );
        }
    }

    #[test]
    fn explicitly_registered_binary_paths_match_exactly() {
        let registered = PathBuf::from("/opt/custom/agent-runner");
        let mut registry = AgentRegistry::builtin();
        registry.apply_overrides(vec![AgentAdapterOverride {
            kind: AgentKind::Claude,
            display_name: None,
            cli_binary: Some(registered.to_string_lossy().into_owned()),
            icon_glyph: None,
            icon_key: None,
            accent_hex: None,
            resume_args: None,
            detect_binaries: Some(vec!["claude".into()]),
        }]);
        assert_eq!(
            detect_agent_executable(&registered, &registry),
            Some(AgentKind::Claude)
        );
        assert_eq!(
            detect_agent_executable(Path::new("/tmp/agent-runner"), &registry),
            None,
            "matching filename alone is not enough for explicitly registered paths"
        );
    }
}

const READER_EOF_DRAIN_TIMEOUT: Duration = Duration::from_millis(200);
const SIGKILL_REAP_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACEFUL_MS: u64 = 1_000;

static SESSION_ID_COUNTER: AtomicU64 = AtomicU64::new(1);
static SESSION_SEQ_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Live PTY master handles held while a session process is active.
///
/// Retained in an `Option` for `session.send`, `session.resize`, and interactive attach while
/// running, and dropped once the child exits and the reader drains so exited sessions do not
/// consume macOS `/dev/ttys*` slots.
struct PtyHandles {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Box<dyn Write + Send>,
}

struct SessionMutableState {
    cols: u16,
    rows: u16,
    process: ProcessState,
    status: AgentStatus,
    meta: SessionMeta,
    labels: BTreeMap<String, String>,
    last_output_at: Instant,
    parent_notify_enabled: bool,
    parent_notify_quiet_ms: u64,
    last_cwd: String,
    preserved: bool,
    recovery_command: Option<String>,
    recovery_source: Option<RecoverySource>,
    osc7577_hint: Option<Osc7577Hint>,
    manual_terminated: bool,
    interrupted_by_daemon: bool,
}

struct AttachClientGuard {
    counter: Arc<AtomicUsize>,
    delivery: Arc<DeliveryState>,
}

impl Drop for AttachClientGuard {
    fn drop(&mut self) {
        let prev = self.counter.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            self.delivery.on_all_clients_disconnected();
        }
    }
}

/// Active interactive attach handle returned by [`SessionManager::attach`].
///
/// Holds the initial ANSI-formatted VT100 snapshot, live raw PTY output broadcast receiver,
/// daemon lifecycle event receiver, and an RAII guard decrementing `attached_clients` on drop.
pub struct AttachSession {
    /// Session metadata captured at attach time.
    pub session: SessionInfo,
    /// Negotiated terminal width in columns.
    pub cols: u16,
    /// Negotiated terminal height in rows.
    pub rows: u16,
    /// Initial formatted VT100 screen snapshot synchronized with `output_rx`.
    pub snapshot: SessionSnapshotNotification,
    /// Live raw PTY output stream starting strictly after `snapshot`.
    pub output_rx: broadcast::Receiver<Vec<u8>>,
    /// Daemon lifecycle event stream subscribed before inspecting session state.
    pub event_rx: broadcast::Receiver<DaemonEvent>,
    _guard: AttachClientGuard,
}

impl AttachSession {
    /// Returns the attached session's unique [`SessionId`].
    pub fn session_id(&self) -> &SessionId {
        &self.session.id
    }

    /// Returns `true` if the session had already exited when attach completed.
    pub fn is_exited(&self) -> bool {
        self.session.process.is_exited()
    }
}

struct SessionEntry {
    id: SessionId,
    address: Option<String>,
    name: Option<String>,
    command: Vec<String>,
    cwd: String,
    created_at_ms: u64,
    created_seq: u64,
    pgid: u32,
    osc7577_token: String,
    recovered_from_session_id: Option<SessionId>,
    state: Mutex<SessionMutableState>,
    pty: Mutex<Option<PtyHandles>>,
    screen: Arc<Mutex<TerminalScreen>>,
    output_tx: broadcast::Sender<Vec<u8>>,
    attached_clients: Arc<AtomicUsize>,
    delivery: Arc<DeliveryState>,
    exit_persisted: Arc<AtomicBool>,
    exit_persist_failed: AtomicBool,
    exit_notify: Arc<Notify>,
}

impl SessionEntry {
    fn observe_foreground_agent(&self) -> Option<AgentKind> {
        let foreground_pgid = {
            let pty = self.pty.try_lock().ok()?;
            pty.as_ref()?.master.as_ref()?.process_group_leader()?
        };
        process_group_agent(foreground_pgid)
    }

    fn snapshot_info(&self) -> SessionInfo {
        let observed = self.observe_foreground_agent();
        let guard = self.state.lock().expect("session state mutex poisoned");
        let mut meta = guard.meta.clone();
        meta.foreground_agent = observed;
        SessionInfo {
            id: self.id.clone(),
            address: self.address.clone(),
            name: self.name.clone(),
            labels: guard.labels.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            cols: guard.cols,
            rows: guard.rows,
            created_at_ms: self.created_at_ms,
            process: guard.process.clone(),
            status: guard.status.clone(),
            meta,
        }
    }

    fn has_session_hash(&self) -> bool {
        let guard = self.state.lock().expect("session state mutex poisoned");
        guard.meta.agent_session_hash.is_some()
    }

    fn agent_kind(&self) -> Option<AgentKind> {
        let guard = self.state.lock().expect("session state mutex poisoned");
        guard.meta.agent_kind.clone()
    }

    fn bind_detected_hash_if_unset(&self, hash: String) -> Option<SessionMeta> {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        if guard.meta.agent_session_hash.is_some() {
            return None;
        }
        guard.meta.agent_session_hash = Some(hash);
        Some(guard.meta.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_meta_patch(
        &self,
        agent_kind: Option<AgentKind>,
        team_id: Option<String>,
        team_name: Option<String>,
        role: Option<TeamRole>,
        parent_session_id: Option<SessionId>,
        agent_session_hash: Option<String>,
        task_summary: Option<String>,
        worktree_path: Option<String>,
    ) -> Option<SessionMeta> {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        let before = guard.meta.clone();
        if let Some(kind) = agent_kind {
            guard.meta.agent_kind = Some(kind);
        }
        if let Some(tid) = team_id {
            guard.meta.team_id = Some(tid);
        }
        if let Some(tname) = team_name {
            guard.meta.team_name = Some(tname);
        }
        if let Some(r) = role {
            guard.meta.role = r;
        }
        if let Some(parent) = parent_session_id {
            guard.meta.parent_session_id = Some(parent);
        }
        if let Some(hash) = agent_session_hash {
            guard.meta.agent_session_hash = Some(hash);
        }
        if let Some(task) = task_summary {
            guard.meta.task_summary = Some(task);
        }
        if let Some(wt) = worktree_path {
            guard.meta.worktree_path = Some(wt);
        }
        if guard.meta != before {
            Some(guard.meta.clone())
        } else {
            None
        }
    }

    fn apply_label_patch(
        &self,
        set: &BTreeMap<String, String>,
        remove: &[String],
    ) -> (SessionMeta, BTreeMap<String, String>, bool) {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        let before = guard.labels.clone();
        for key in remove {
            guard.labels.remove(key);
        }
        for (k, v) in set {
            guard.labels.insert(k.clone(), v.clone());
        }
        let changed = guard.labels != before;
        (guard.meta.clone(), guard.labels.clone(), changed)
    }

    fn is_exited(&self) -> bool {
        let guard = self.state.lock().expect("session state mutex poisoned");
        guard.process.is_exited()
    }

    fn is_fully_terminated(&self) -> bool {
        self.is_exited()
            && self.exit_persisted.load(Ordering::Acquire)
            && !is_process_group_alive(self.pgid)
    }

    fn commit_persisted_exit(
        &self,
        persist_result: Result<(), CoreError>,
        exit_code: Option<i32>,
        signal: Option<String>,
        exited_at_ms: u64,
    ) -> Result<(), CoreError> {
        if let Err(err) = persist_result {
            self.exit_persist_failed.store(true, Ordering::Release);
            return Err(err);
        }
        self.exit_persisted.store(true, Ordering::Release);
        self.exit_persist_failed.store(false, Ordering::Release);
        if let Ok(mut state) = self.state.lock() {
            state.process = ProcessState::Exited {
                exit_code,
                signal,
                exited_at_ms,
            };
        }
        Ok(())
    }

    /// Applies an OSC 7501 or `session.report` status transition uniformly:
    /// - updates `state` and `updated_at_ms`
    /// - replaces `app` when `Some`, otherwise preserves the existing `app`
    /// - replaces `message` (clearing any stale message when `None`)
    /// - populates `attention` when transitioning to / updating `Blocked` (preserving `since_ms`
    ///   when already blocked), and clears `attention` on all other states
    ///
    /// Returns `(previous, current)` status snapshots.
    fn apply_status_update(
        &self,
        state: AgentState,
        app: Option<String>,
        message: Option<String>,
        choices: Vec<String>,
    ) -> (AgentStatus, AgentStatus) {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        let now_ms = current_unix_ms();
        let previous = guard.status.clone();
        guard.status.state = state;
        if let Some(app) = app {
            guard.status.app = Some(app);
        }
        guard.status.message = message.clone();
        guard.status.updated_at_ms = now_ms;
        if state == AgentState::Blocked {
            let since_ms = if previous.state == AgentState::Blocked {
                previous
                    .attention
                    .as_ref()
                    .map(|attn| attn.since_ms)
                    .unwrap_or(now_ms)
            } else {
                now_ms
            };
            guard.status.attention = Some(AttentionInfo {
                reason: message,
                choices,
                since_ms,
                inferred: false,
            });
        } else {
            guard.status.attention = None;
        }
        let current = guard.status.clone();
        (previous, current)
    }

    /// Records fresh PTY output timestamp and, when `clear_inferred` is `true`, automatically
    /// clears an inferred `Blocked` state back to `Working`.
    ///
    /// Returns `Some((previous, current))` when an inferred attention state was cleared.
    fn record_pty_output(&self, clear_inferred: bool) -> Option<(AgentStatus, AgentStatus)> {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        guard.last_output_at = Instant::now();
        if clear_inferred
            && guard.status.state == AgentState::Blocked
            && guard
                .status
                .attention
                .as_ref()
                .is_some_and(|attn| attn.inferred)
        {
            let previous = guard.status.clone();
            guard.status.state = AgentState::Working;
            guard.status.message = None;
            guard.status.attention = None;
            guard.status.updated_at_ms = current_unix_ms();
            let current = guard.status.clone();
            return Some((previous, current));
        }
        None
    }

    /// Best-effort write of [`OSC7501_PROBE_ACK`] back to the PTY master writer.
    fn write_probe_ack(&self) {
        if let Ok(mut pty_guard) = self.pty.lock()
            && let Some(pty) = pty_guard.as_mut()
        {
            let _ = pty.writer.write_all(OSC7501_PROBE_ACK);
            let _ = pty.writer.flush();
        }
    }

    /// Feeds raw PTY output bytes into the VT100 screen engine and broadcasts them atomically
    /// under the screen mutex so newly attached clients observe zero dropped or duplicated bytes
    /// across the snapshot-to-live-stream boundary.
    fn process_output_chunk(&self, bytes: &[u8]) {
        if let Ok(mut term) = self.screen.lock() {
            term.process(bytes);
            let _ = self.output_tx.send(bytes.to_vec());
        }
    }
}

/// Single emission path for [`DaemonEvent`]s: persists to the optional [`SessionStore`] first,
/// then broadcasts, so audit trails never depend on broadcast subscribers keeping up.
#[derive(Clone)]
struct EventSink {
    tx: broadcast::Sender<DaemonEvent>,
    store: Option<Arc<SessionStore>>,
    recovery_store: Option<Arc<RecoveryStore>>,
}

impl EventSink {
    fn persist_only(&self, event: &DaemonEvent) -> Result<(), CoreError> {
        if let Some(ref recovery) = self.recovery_store
            && let DaemonEvent::SessionMetaUpdated {
                session_id,
                meta,
                labels,
                timestamp_ms,
                ..
            } = event
        {
            let _ = recovery.update_live(session_id, |rec| {
                rec.meta = meta.clone();
                if let Some(lbls) = labels {
                    rec.labels = lbls.clone();
                }
                rec.updated_at_ms = *timestamp_ms;
            });
        }
        let Some(store) = &self.store else {
            return Ok(());
        };
        if let Err(err) = store.record_event(event) {
            eprintln!(
                "wells: failed to persist {} for session {}: {err}",
                event.event_name(),
                event.session_id()
            );
            return Err(err);
        }
        Ok(())
    }

    fn emit(&self, event: DaemonEvent) {
        let _ = self.persist_only(&event);
        let _ = self.tx.send(event);
    }
}

struct ActiveSupervision {
    targets: Vec<SessionId>,
    cancelling: Arc<AtomicBool>,
    cancel_tx: oneshot::Sender<Option<InterruptReport>>,
}

/// Registry and lifecycle manager for persistent macOS PTY sessions inside the daemon.
pub struct SessionManager {
    socket_path: PathBuf,
    sessions: Mutex<HashMap<SessionId, Arc<SessionEntry>>>,
    supervisions: Arc<Mutex<HashMap<String, ActiveSupervision>>>,
    next_address: AtomicU64,
    adoption_lock: Mutex<()>,
    recovery_lock: Mutex<()>,
    recovery_store: Option<Arc<RecoveryStore>>,
    sink: EventSink,
    quota_statusline: OnceLock<StatuslineHook>,
}

impl SessionManager {
    /// Creates an empty in-memory [`SessionManager`] bound to the given daemon Unix socket path.
    pub fn new(socket_path: PathBuf) -> Self {
        Self::with_store(socket_path, None)
    }

    /// Creates an empty [`SessionManager`] that persists every lifecycle event to `store`.
    ///
    /// Seeds the monotonic short address counter (`t1`, `t2`, ...) strictly above any persisted
    /// short address found in `store`, ensuring exited/removed addresses are never reused across
    /// daemon restarts.
    pub fn with_store(socket_path: PathBuf, store: Option<Arc<SessionStore>>) -> Self {
        let (tx, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        let initial_next_address = store
            .as_ref()
            .map(|s| s.max_short_address().saturating_add(1))
            .unwrap_or(1)
            .max(1);
        let recovery_store = store.as_ref().and_then(|s| {
            match RecoveryStore::open(s.state_dir(), current_unix_ms()) {
                Ok((rstore, _reconciled)) => Some(Arc::new(rstore)),
                Err(err) => {
                    eprintln!(
                        "wells: recovery store disabled; cannot open {:?}: {err}",
                        s.state_dir()
                    );
                    None
                }
            }
        });
        Self {
            socket_path,
            sessions: Mutex::new(HashMap::new()),
            supervisions: Arc::new(Mutex::new(HashMap::new())),
            next_address: AtomicU64::new(initial_next_address),
            adoption_lock: Mutex::new(()),
            recovery_lock: Mutex::new(()),
            recovery_store: recovery_store.clone(),
            sink: EventSink {
                tx,
                store,
                recovery_store,
            },
            quota_statusline: OnceLock::new(),
        }
    }

    pub fn enable_quota_statusline(&self, hook: StatuslineHook) {
        let _ = self.quota_statusline.set(hook);
    }

    fn allocate_short_address(&self) -> String {
        let n = self.next_address.fetch_add(1, Ordering::Relaxed);
        format_short_address(n)
    }

    /// Subscribes a new receiver to the daemon real-time [`DaemonEvent`] broadcast bus.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.sink.tx.subscribe()
    }

    fn emit_event(&self, event: DaemonEvent) {
        self.sink.emit(event);
    }

    fn contains_session(&self, id: &SessionId) -> bool {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        guard.contains_key(id)
    }

    /// Returns `(total_session_count, running_session_count)`.
    pub fn counts(&self) -> (usize, usize) {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let total = guard.len();
        let running = guard.values().filter(|entry| !entry.is_exited()).count();
        (total, running)
    }

    /// Normalizes a requested parent and maps a name, short address, or ID prefix of a known
    /// session to its canonical ID; unknown values are kept verbatim.
    pub fn canonical_parent_id(&self, raw: Option<SessionId>) -> Option<SessionId> {
        let requested = normalize_opt_string(raw.map(|sid| sid.0))?;
        Some(
            self.resolve_target(&requested)
                .unwrap_or_else(|_| SessionId::new(requested)),
        )
    }

    /// Resolves `target` by short address, exact name, exact ID, or unique ID prefix
    /// (with optional `local:` prefix), preferring live sessions over exited ones on name match.
    pub fn resolve_target(&self, target: &str) -> Result<SessionId, JsonRpcError> {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let items: Vec<(SessionId, Option<String>, Option<String>, bool)> = guard
            .values()
            .map(|entry| {
                (
                    entry.id.clone(),
                    entry.address.clone(),
                    entry.name.clone(),
                    entry.is_exited(),
                )
            })
            .collect();
        resolve_target_candidates(
            items
                .iter()
                .map(|(id, address, name, is_exited)| TargetCandidate {
                    id,
                    address: address.as_deref(),
                    name: name.as_deref(),
                    is_exited: *is_exited,
                }),
            target,
            TargetLookupPolicy::PreferLive,
        )
    }

    /// Spawns a new managed macOS PTY session and registers it in the daemon.
    ///
    /// Duplicate session names are rejected across all stored sessions (running or exited)
    /// until the prior session is removed via `session.remove`, keeping name lookup unambiguous.
    pub fn spawn(&self, params: SessionSpawnParams) -> Result<SessionSpawnResult, JsonRpcError> {
        self.spawn_with_recovery(params, None, false, None, None)
    }

    fn spawn_with_recovery(
        &self,
        params: SessionSpawnParams,
        recovered_from_session_id: Option<SessionId>,
        initial_preserved: bool,
        initial_recovery_command: Option<String>,
        initial_recovery_source: Option<RecoverySource>,
    ) -> Result<SessionSpawnResult, JsonRpcError> {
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

        validate_labels(&params.labels)?;

        let command = resolve_command(params.command)?;
        let cwd = resolve_cwd(params.cwd.as_deref())?;

        let agent_kind = params
            .agent_kind
            .unwrap_or_else(|| AgentRegistry::load_default().detect_from_command(&command));
        let role = params.role.unwrap_or_default();
        let team_id = normalize_opt_string(params.team_id);
        let team_name = normalize_opt_string(params.team_name);
        let parent_session_id = self.canonical_parent_id(params.parent_session_id);
        let agent_session_hash = normalize_opt_string(params.agent_session_hash);
        let task_summary = normalize_opt_string(params.task_summary);
        let worktree_path = normalize_opt_string(params.worktree_path);
        let meta = SessionMeta {
            agent_kind: Some(agent_kind.clone()),
            team_id: team_id.clone(),
            team_name,
            role,
            parent_session_id: parent_session_id.clone(),
            agent_session_hash,
            task_summary,
            worktree_path,
            foreground_agent: None,
        };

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

        let address = self.allocate_short_address();

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| JsonRpcError::internal_error(format!("failed to open PTY: {err}")))?;

        let hooked = self
            .quota_statusline
            .get()
            .and_then(|hook| hook.argv_for(&command, Path::new(&cwd), &params.env));
        let argv = hooked.as_deref().unwrap_or(&command);
        let mut cmd = CommandBuilder::new(&argv[0]);
        if argv.len() > 1 {
            cmd.args(&argv[1..]);
        }
        cmd.cwd(&cwd);

        // Inject wells runtime variables and standard terminal capabilities.
        cmd.env("WELLS_SESSION_ID", id.as_str());
        cmd.env("WELLS_SESSION_ADDRESS", &address);
        if let Some(ref session_name) = name {
            cmd.env("WELLS_SESSION_NAME", session_name);
        } else {
            cmd.env_remove("WELLS_SESSION_NAME");
        }
        cmd.env("WELLS_SOCKET", self.socket_path.to_string_lossy().as_ref());
        cmd.env("WELLS_AGENT_KIND", agent_kind.as_str());
        cmd.env("WELLS_TEAM_ROLE", role.as_str());
        if let Some(ref tid) = team_id {
            cmd.env("WELLS_TEAM_ID", tid);
        } else {
            cmd.env_remove("WELLS_TEAM_ID");
        }
        if let Some(ref parent_id) = parent_session_id {
            cmd.env("WELLS_PARENT_SESSION_ID", parent_id.as_str());
        } else {
            cmd.env_remove("WELLS_PARENT_SESSION_ID");
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let osc7577_token = generate_osc7577_token();
        cmd.env(ENV_OSC7577_TOKEN, &osc7577_token);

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
        let screen = Arc::new(Mutex::new(TerminalScreen::new(cols, rows)));
        let (output_tx, _) = broadcast::channel(ATTACH_OUTPUT_CAPACITY);
        let attached_clients = Arc::new(AtomicUsize::new(0));
        let delivery = Arc::new(DeliveryState::new());
        let exit_notify = Arc::new(Notify::new());

        let entry = Arc::new(SessionEntry {
            id: id.clone(),
            address: Some(address),
            name: name.clone(),
            command,
            cwd: cwd.clone(),
            created_at_ms: now_ms,
            created_seq,
            pgid: pid,
            osc7577_token,
            recovered_from_session_id: recovered_from_session_id.clone(),
            state: Mutex::new(SessionMutableState {
                cols,
                rows,
                process: ProcessState::Running { pid },
                status: AgentStatus {
                    state: AgentState::Idle,
                    app: None,
                    message: None,
                    updated_at_ms: now_ms,
                    attention: None,
                },
                meta,
                labels: params.labels,
                last_output_at: Instant::now(),
                parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                last_cwd: cwd,
                preserved: initial_preserved,
                recovery_command: initial_recovery_command.clone(),
                recovery_source: initial_recovery_source,
                osc7577_hint: None,
                manual_terminated: false,
                interrupted_by_daemon: false,
            }),
            pty: Mutex::new(Some(PtyHandles {
                master: Some(pair.master),
                writer,
            })),
            screen: Arc::clone(&screen),
            output_tx,
            attached_clients,
            delivery,
            exit_persisted: Arc::new(AtomicBool::new(false)),
            exit_persist_failed: AtomicBool::new(false),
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

        // Emit `SessionSpawned` BEFORE launching reader/waiter threads so subscribers always
        // observe `SessionSpawned` strictly prior to any status transition or exit for this session.
        let spawned_info = entry.snapshot_info();
        if let Some(ref rstore) = self.recovery_store {
            let mut rec = RecoveryRecord::from_spawn(
                &spawned_info,
                Some(rstore.daemon_pid()),
                recovered_from_session_id,
                now_ms,
            );
            rec.preserved = initial_preserved;
            rec.recovery_command = initial_recovery_command;
            rec.recovery_source = initial_recovery_source;
            if let Err(err) = rstore.register_spawn(rec) {
                eprintln!(
                    "wells: failed to register recovery state for session {}: {err}",
                    spawned_info.id
                );
            }
        }
        self.emit_event(DaemonEvent::SessionSpawned {
            session: spawned_info.clone(),
            timestamp_ms: now_ms,
        });

        let reader_done = Arc::new((Mutex::new(false), Condvar::new()));

        // Dedicated blocking reader thread continuously drains the PTY master so the child
        // can never stall on a full macOS kernel PTY buffer.
        let reader_entry = Arc::clone(&entry);
        let reader_done_signal = Arc::clone(&reader_done);
        let reader_sink = self.sink.clone();
        let reader_recovery = self.recovery_store.clone();
        let _ = std::thread::Builder::new()
            .name(format!("wells-pty-read-{}", id.as_str()))
            .spawn(move || {
                const MAX_LINE_SCAN_BYTES: usize = 4096;
                let mut scanner = Osc7501Scanner::new();
                let mut osc_recovery = OscRecoveryScanner::new();
                let mut line_buf: Vec<u8> = Vec::with_capacity(256);
                let mut chunk = [0u8; 4096];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => {
                            if !line_buf.is_empty() && !reader_entry.has_session_hash() {
                                let line = String::from_utf8_lossy(&line_buf);
                                if let Some(hash) = extract_session_hash_from_line(
                                    reader_entry.agent_kind().as_ref(),
                                    &line,
                                ) && let Some(updated_meta) =
                                    reader_entry.bind_detected_hash_if_unset(hash)
                                {
                                    reader_sink.emit(DaemonEvent::SessionMetaUpdated {
                                        session_id: reader_entry.id.clone(),
                                        name: reader_entry.name.clone(),
                                        meta: updated_meta,
                                        labels: None,
                                        timestamp_ms: current_unix_ms(),
                                    });
                                }
                            }
                            break;
                        }
                        Ok(n) => {
                            let bytes = &chunk[..n];
                            let events = scanner.feed(bytes);
                            let recovery_events = osc_recovery.feed(bytes);
                            let has_osc_status = events
                                .iter()
                                .any(|ev| matches!(ev, Osc7501Event::Status(_)));
                            reader_entry.process_output_chunk(bytes);
                            for rec_ev in recovery_events {
                                let now_ms = current_unix_ms();
                                match rec_ev {
                                    OscRecoveryEvent::Cwd(new_cwd) => {
                                        if let Ok(mut st) = reader_entry.state.lock() {
                                            st.last_cwd = new_cwd.clone();
                                        }
                                        if let Some(ref rstore) = reader_recovery {
                                            let _ = rstore.update_live(&reader_entry.id, |rec| {
                                                rec.last_cwd = Some(new_cwd.clone());
                                                rec.updated_at_ms = now_ms;
                                            });
                                        }
                                    }
                                    OscRecoveryEvent::Resume(update) => {
                                        let authenticated =
                                            update.mac.as_deref().is_some_and(|m| {
                                                verify_osc7577_mac(
                                                    &reader_entry.osc7577_token,
                                                    &update.body_without_mac,
                                                    m,
                                                )
                                            });
                                        let osc_cwd = update.cwd.clone();
                                        let osc_hash = update
                                            .session_hash
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|h| is_valid_recovery_hash(h))
                                            .map(str::to_owned);
                                        let hint = Osc7577Hint {
                                            cwd: update.cwd,
                                            argv: update.argv,
                                            resume_cmd: update.resume_cmd,
                                            agent: update.agent,
                                            session_hash: update.session_hash,
                                            preserve_hint: update.preserve_hint,
                                            authenticated,
                                            received_at_ms: now_ms,
                                        };
                                        if let Ok(mut st) = reader_entry.state.lock() {
                                            if let Some(ref c) = osc_cwd {
                                                st.last_cwd = c.clone();
                                            }
                                            st.osc7577_hint = Some(hint.clone());
                                        }
                                        if let Some(ref rstore) = reader_recovery {
                                            let _ = rstore.update_live(&reader_entry.id, |rec| {
                                                if let Some(ref c) = osc_cwd {
                                                    rec.last_cwd = Some(c.clone());
                                                }
                                                rec.osc7577_hint = Some(hint.clone());
                                                rec.updated_at_ms = now_ms;
                                            });
                                        }
                                        if let Some(valid_hash) = osc_hash
                                            && let Some(updated_meta) =
                                                reader_entry.bind_detected_hash_if_unset(valid_hash)
                                        {
                                            reader_sink.emit(DaemonEvent::SessionMetaUpdated {
                                                session_id: reader_entry.id.clone(),
                                                name: reader_entry.name.clone(),
                                                meta: updated_meta,
                                                labels: None,
                                                timestamp_ms: now_ms,
                                            });
                                        }
                                    }
                                    OscRecoveryEvent::Clear => {
                                        if let Ok(mut st) = reader_entry.state.lock() {
                                            st.osc7577_hint = None;
                                        }
                                        if let Some(ref rstore) = reader_recovery {
                                            let _ = rstore.update_live(&reader_entry.id, |rec| {
                                                rec.osc7577_hint = None;
                                                rec.updated_at_ms = now_ms;
                                            });
                                        }
                                    }
                                }
                            }
                            if let Some((previous, current)) =
                                reader_entry.record_pty_output(!has_osc_status)
                            {
                                let timestamp_ms = current.updated_at_ms;
                                reader_sink.emit(DaemonEvent::SessionStatusChanged {
                                    session_id: reader_entry.id.clone(),
                                    name: reader_entry.name.clone(),
                                    previous,
                                    current,
                                    timestamp_ms,
                                });
                            }
                            for event in events {
                                match event {
                                    Osc7501Event::Status(update) => {
                                        let osc_hash = update.session_hash;
                                        let osc_task = update.task;
                                        let (previous, current) = reader_entry.apply_status_update(
                                            update.state,
                                            update.app,
                                            update.message,
                                            Vec::new(),
                                        );
                                        if current.state == AgentState::Blocked {
                                            reader_entry.delivery.wake();
                                        }
                                        let timestamp_ms = current.updated_at_ms;
                                        reader_sink.emit(DaemonEvent::SessionStatusChanged {
                                            session_id: reader_entry.id.clone(),
                                            name: reader_entry.name.clone(),
                                            previous,
                                            current,
                                            timestamp_ms,
                                        });
                                        if (osc_hash.is_some() || osc_task.is_some())
                                            && let Some(updated_meta) = reader_entry
                                                .apply_meta_patch(
                                                    None, None, None, None, None, osc_hash,
                                                    osc_task, None,
                                                )
                                        {
                                            reader_sink.emit(DaemonEvent::SessionMetaUpdated {
                                                session_id: reader_entry.id.clone(),
                                                name: reader_entry.name.clone(),
                                                meta: updated_meta,
                                                labels: None,
                                                timestamp_ms,
                                            });
                                        }
                                    }
                                    Osc7501Event::Probe => {
                                        reader_entry.write_probe_ack();
                                    }
                                }
                            }

                            // Scan completed PTY output lines for vendor-native session hashes
                            // until a hash is bound on this session.
                            if !reader_entry.has_session_hash() {
                                for &b in bytes {
                                    if b == b'\n' || b == b'\r' {
                                        if !line_buf.is_empty() {
                                            let line = String::from_utf8_lossy(&line_buf);
                                            if let Some(hash) = extract_session_hash_from_line(
                                                reader_entry.agent_kind().as_ref(),
                                                &line,
                                            ) && let Some(updated_meta) =
                                                reader_entry.bind_detected_hash_if_unset(hash)
                                            {
                                                reader_sink.emit(DaemonEvent::SessionMetaUpdated {
                                                    session_id: reader_entry.id.clone(),
                                                    name: reader_entry.name.clone(),
                                                    meta: updated_meta,
                                                    labels: None,
                                                    timestamp_ms: current_unix_ms(),
                                                });
                                            }
                                            line_buf.clear();
                                        }
                                    } else if line_buf.len() < MAX_LINE_SCAN_BYTES {
                                        line_buf.push(b);
                                    }
                                }
                            } else if !line_buf.is_empty() {
                                line_buf.clear();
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
        let waiter_sink = self.sink.clone();
        let waiter_recovery = self.recovery_store.clone();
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
                // Release PTY master/writer FDs now that the child has exited and output drained.
                if let Ok(mut pty_guard) = waiter_entry.pty.lock() {
                    *pty_guard = None;
                }
                if let Some(ref rstore) = waiter_recovery {
                    let (manual, interrupted) = waiter_entry
                        .state
                        .lock()
                        .map(|st| (st.manual_terminated, st.interrupted_by_daemon))
                        .unwrap_or((false, false));
                    let _ = rstore.update_live(&waiter_entry.id, |rec| {
                        if manual {
                            rec.manual_terminated = true;
                        } else if interrupted {
                            rec.interrupted_by_daemon = true;
                        } else {
                            rec.exited_cleanly = true;
                        }
                        rec.updated_at_ms = exited_at_ms;
                    });
                }
                let exit_event = DaemonEvent::SessionExited {
                    session_id: waiter_entry.id.clone(),
                    name: waiter_entry.name.clone(),
                    exit_code,
                    signal: signal.clone(),
                    timestamp_ms: exited_at_ms,
                };
                // Persist `SessionExited` strictly BEFORE flipping in-memory `Exited` state or
                // broadcasting the event, so `wells server stop` (`shutdown_all`), `wells wait`,
                // and `wells rm` never observe `Exited` before the record is durably on disk.
                let committed = waiter_entry.commit_persisted_exit(
                    waiter_sink.persist_only(&exit_event),
                    exit_code,
                    signal,
                    exited_at_ms,
                );
                if committed.is_ok() {
                    let _ = waiter_sink.tx.send(exit_event);
                }
                waiter_entry
                    .delivery
                    .cancel_all("session exited before delivery could be sent");
                waiter_entry.exit_notify.notify_waiters();
            });

        Ok(SessionSpawnResult {
            session: spawned_info,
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

    /// Reads rendered VT100 plain text (default) or raw ring-buffer bytes (`raw == true`)
    /// from the target session.
    pub fn read(&self, params: SessionReadParams) -> Result<SessionReadResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        let info = entry.snapshot_info();
        let (content, _line_count, truncated) = {
            let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
            if params.raw {
                screen.read_raw(params.lines)
            } else {
                screen.read_plain(params.lines)
            }
        };

        Ok(SessionReadResult {
            session_id: info.id,
            raw: params.raw,
            content,
            cols: info.cols,
            rows: info.rows,
            truncated,
        })
    }

    /// Writes encoded UTF-8 text and/or named special keys directly to a running session's PTY.
    ///
    /// Returns [`wells_protocol::error_code::SESSION_ALREADY_EXITED`] (`-32003`) if the session
    /// has already exited, or [`wells_protocol::error_code::INVALID_PARAMS`] (`-32602`) if
    /// neither `text` nor `keys` is supplied or an unknown key name is given.
    pub fn send(&self, params: SessionSendParams) -> Result<SessionSendResult, JsonRpcError> {
        if params.text.is_none() && params.keys.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session.send requires at least `text` or `keys`",
            ));
        }

        let payload = encode_send_payload(params.text.as_deref(), &params.keys, !params.no_enter)
            .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;

        let entry = self.lookup_entry_live(&params.target)?;
        if entry.is_exited() {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        let mut pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
        let Some(pty) = pty_guard.as_mut() else {
            return Err(JsonRpcError::session_already_exited(&params.target));
        };

        pty.writer.write_all(&payload).map_err(|err| {
            if entry.is_exited() {
                JsonRpcError::session_already_exited(&params.target)
            } else {
                JsonRpcError::internal_error(format!("failed to write to PTY stdin: {err}"))
            }
        })?;
        pty.writer.flush().map_err(|err| {
            if entry.is_exited() {
                JsonRpcError::session_already_exited(&params.target)
            } else {
                JsonRpcError::internal_error(format!("failed to flush PTY stdin: {err}"))
            }
        })?;

        Ok(SessionSendResult {
            session_id: entry.id.clone(),
            bytes_written: payload.len(),
        })
    }

    /// Safely delivers an automated message to a live session with draft protection,
    /// blocked-state refusal, FIFO concurrency queueing, cancellation, and `idempotency_key`
    /// deduplication (F37, ADR-0021).
    pub async fn deliver(
        &self,
        params: SessionDeliverParams,
    ) -> Result<SessionDeliverResult, JsonRpcError> {
        let payload = encode_send_payload(Some(params.text.as_str()), &[], !params.no_enter)
            .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;
        if payload.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session.deliver requires non-empty text when no_enter is true",
            ));
        }

        let idempotency_key = match params.idempotency_key {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(JsonRpcError::invalid_params(
                        "idempotency_key must not be empty when provided",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let quiet_window =
            Duration::from_millis(params.quiet_ms.unwrap_or(DEFAULT_DELIVERY_QUIET_MS));
        let entry = self.lookup_entry_live(&params.target)?;
        let delivery_id = next_delivery_id();
        let now = Instant::now();

        enum EnqueueOutcome {
            Immediate(SessionDeliverResult),
            Wait {
                rx: oneshot::Receiver<DeliveryResolution>,
                wait_timeout: Duration,
                spawn_flusher: bool,
            },
            NonBlockingQueued {
                result: SessionDeliverResult,
                spawn_flusher: bool,
            },
        }

        let outcome = {
            let mut inner = entry
                .delivery
                .inner
                .lock()
                .expect("delivery state mutex poisoned");

            // 1. Deduplicate against both completed deliveries and currently queued items.
            if let Some(ref key) = idempotency_key
                && inner.is_duplicate_key(key)
            {
                EnqueueOutcome::Immediate(SessionDeliverResult {
                    session_id: entry.id.clone(),
                    delivery_id: delivery_id.clone(),
                    status: DeliveryStatus::DuplicateIgnored,
                    bytes_written: 0,
                    waited_ms: 0,
                    queued_depth: inner.queue.len(),
                    reason: Some(DUPLICATE_IGNORED_REASON.to_owned()),
                })
            } else {
                // 2. Check liveness & Blocked guard (lock order: delivery.inner -> entry.state).
                let (is_exited, is_blocked) = {
                    let st = entry.state.lock().expect("session state mutex poisoned");
                    (
                        st.process.is_exited(),
                        st.status.state == AgentState::Blocked,
                    )
                };

                if is_exited {
                    return Err(JsonRpcError::session_already_exited(&params.target));
                }

                if is_blocked && !params.allow_while_blocked {
                    EnqueueOutcome::Immediate(SessionDeliverResult {
                        session_id: entry.id.clone(),
                        delivery_id: delivery_id.clone(),
                        status: DeliveryStatus::BlockedRefused,
                        bytes_written: 0,
                        waited_ms: 0,
                        queued_depth: inner.queue.len(),
                        reason: Some(BLOCKED_REFUSED_REASON.to_owned()),
                    })
                } else if inner.queue.is_empty()
                    && !is_user_typing_draft(&inner.draft, now, quiet_window)
                {
                    // 3. Fast path: no active draft and empty queue -> write atomically right now.
                    let bytes_written = write_entry_pty_bytes(&entry, &payload, &params.target)?;
                    if let Some(key) = idempotency_key {
                        inner.delivered_keys.insert(key);
                    }
                    EnqueueOutcome::Immediate(SessionDeliverResult {
                        session_id: entry.id.clone(),
                        delivery_id: delivery_id.clone(),
                        status: DeliveryStatus::Sent,
                        bytes_written,
                        waited_ms: 0,
                        queued_depth: 0,
                        reason: None,
                    })
                } else if params.timeout_ms == Some(0) {
                    // 4. Non-blocking queue mode: enqueue in background and return immediately.
                    inner.queue.push_back(QueuedDelivery {
                        delivery_id: delivery_id.clone(),
                        payload,
                        idempotency_key,
                        quiet_window,
                        allow_while_blocked: params.allow_while_blocked,
                        enqueued_at: now,
                        responder: None,
                    });
                    let queued_depth = inner.queue.len();
                    let spawn_flusher = !inner.flusher_running;
                    if spawn_flusher {
                        inner.flusher_running = true;
                    }
                    EnqueueOutcome::NonBlockingQueued {
                        result: SessionDeliverResult {
                            session_id: entry.id.clone(),
                            delivery_id: delivery_id.clone(),
                            status: DeliveryStatus::Queued,
                            bytes_written: 0,
                            waited_ms: 0,
                            queued_depth,
                            reason: None,
                        },
                        spawn_flusher,
                    }
                } else {
                    // 5. Blocking deferred FIFO wait up to `timeout_ms`.
                    let (tx, rx) = oneshot::channel();
                    inner.queue.push_back(QueuedDelivery {
                        delivery_id: delivery_id.clone(),
                        payload,
                        idempotency_key,
                        quiet_window,
                        allow_while_blocked: params.allow_while_blocked,
                        enqueued_at: now,
                        responder: Some(tx),
                    });
                    let spawn_flusher = !inner.flusher_running;
                    if spawn_flusher {
                        inner.flusher_running = true;
                    }
                    let wait_timeout = Duration::from_millis(
                        params.timeout_ms.unwrap_or(DEFAULT_DELIVERY_TIMEOUT_MS),
                    );
                    EnqueueOutcome::Wait {
                        rx,
                        wait_timeout,
                        spawn_flusher,
                    }
                }
            }
        };

        match outcome {
            EnqueueOutcome::Immediate(result) => Ok(result),
            EnqueueOutcome::NonBlockingQueued {
                result,
                spawn_flusher,
            } => {
                if spawn_flusher {
                    spawn_delivery_flusher(Arc::clone(&entry));
                }
                entry.delivery.wake();
                Ok(result)
            }
            EnqueueOutcome::Wait {
                mut rx,
                wait_timeout,
                spawn_flusher,
            } => {
                if spawn_flusher {
                    spawn_delivery_flusher(Arc::clone(&entry));
                }
                entry.delivery.wake();

                let mut cancel_guard = QueuedDeliveryCancelGuard {
                    delivery: Arc::clone(&entry.delivery),
                    delivery_id: delivery_id.clone(),
                    armed: true,
                };

                match tokio::time::timeout(wait_timeout, &mut rx).await {
                    Ok(Ok(resolution)) => {
                        cancel_guard.armed = false;
                        Ok(SessionDeliverResult {
                            session_id: entry.id.clone(),
                            delivery_id,
                            status: resolution.status,
                            bytes_written: resolution.bytes_written,
                            waited_ms: resolution.waited_ms,
                            queued_depth: resolution.queued_depth,
                            reason: resolution.reason,
                        })
                    }
                    Ok(Err(_)) => {
                        cancel_guard.armed = false;
                        Ok(SessionDeliverResult {
                            session_id: entry.id.clone(),
                            delivery_id,
                            status: DeliveryStatus::Cancelled,
                            bytes_written: 0,
                            waited_ms: now.elapsed().as_millis() as u64,
                            queued_depth: entry.delivery.queued_len(),
                            reason: Some("delivery cancelled".to_owned()),
                        })
                    }
                    Err(_elapsed) => {
                        cancel_guard.armed = false;
                        let (removed, remaining_depth) = {
                            let mut inner = entry
                                .delivery
                                .inner
                                .lock()
                                .expect("delivery state mutex poisoned");
                            let removed = inner.remove_by_id(&delivery_id).is_some();
                            let depth = inner.queue.len();
                            (removed, depth)
                        };
                        if removed {
                            entry.delivery.wake();
                            Ok(SessionDeliverResult {
                                session_id: entry.id.clone(),
                                delivery_id,
                                status: DeliveryStatus::TimedOut,
                                bytes_written: 0,
                                waited_ms: now.elapsed().as_millis() as u64,
                                queued_depth: remaining_depth,
                                reason: Some(format!(
                                    "timed out after {}ms while waiting for active user draft to finish",
                                    wait_timeout.as_millis()
                                )),
                            })
                        } else if let Ok(resolution) = rx.try_recv() {
                            // Flusher already completed this delivery right at the timeout boundary.
                            Ok(SessionDeliverResult {
                                session_id: entry.id.clone(),
                                delivery_id,
                                status: resolution.status,
                                bytes_written: resolution.bytes_written,
                                waited_ms: resolution.waited_ms,
                                queued_depth: resolution.queued_depth,
                                reason: resolution.reason,
                            })
                        } else {
                            Ok(SessionDeliverResult {
                                session_id: entry.id.clone(),
                                delivery_id,
                                status: DeliveryStatus::TimedOut,
                                bytes_written: 0,
                                waited_ms: now.elapsed().as_millis() as u64,
                                queued_depth: remaining_depth,
                                reason: Some(format!(
                                    "timed out after {}ms while waiting for active user draft to finish",
                                    wait_timeout.as_millis()
                                )),
                            })
                        }
                    }
                }
            }
        }
    }

    /// Cancels one specific queued delivery (`params.delivery_id = Some(...)`) or all queued
    /// deliveries (`params.delivery_id = None`) for `params.target`.
    pub fn deliver_cancel(
        &self,
        params: SessionDeliverCancelParams,
    ) -> Result<SessionDeliverCancelResult, JsonRpcError> {
        let delivery_id = match params.delivery_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(JsonRpcError::invalid_params(
                        "delivery_id must not be empty when provided",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let entry = self.lookup_entry(&params.target)?;
        let cancelled = entry.delivery.cancel_matching(
            delivery_id.as_deref(),
            "cancelled by session.deliver_cancel",
        );

        Ok(SessionDeliverCancelResult {
            session_id: entry.id.clone(),
            cancelled,
        })
    }

    /// Resizes both the live macOS PTY and the session's VT100 screen engine.
    pub fn resize(&self, params: SessionResizeParams) -> Result<SessionResizeResult, JsonRpcError> {
        if params.cols == 0 || params.rows == 0 {
            return Err(JsonRpcError::invalid_params(format!(
                "terminal dimensions must be non-zero (got {}x{})",
                params.cols, params.rows
            )));
        }

        let entry = self.lookup_entry_live(&params.target)?;
        if entry.is_exited() {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        {
            let pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
            let Some(pty) = pty_guard.as_ref() else {
                return Err(JsonRpcError::session_already_exited(&params.target));
            };
            if let Some(master) = pty.master.as_ref() {
                master
                    .resize(PtySize {
                        rows: params.rows,
                        cols: params.cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(|err| {
                        JsonRpcError::internal_error(format!("failed to resize PTY: {err}"))
                    })?;
            }
        }

        {
            let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
            screen.resize(params.cols, params.rows);
        }

        {
            let mut state = entry.state.lock().expect("session state mutex poisoned");
            state.cols = params.cols;
            state.rows = params.rows;
        }
        if let Some(ref rstore) = self.recovery_store {
            let now_ms = current_unix_ms();
            let _ = rstore.update_live(&entry.id, |rec| {
                rec.cols = params.cols;
                rec.rows = params.rows;
                rec.updated_at_ms = now_ms;
            });
        }

        Ok(SessionResizeResult {
            session_id: entry.id.clone(),
            cols: params.cols,
            rows: params.rows,
        })
    }

    /// Attaches an interactive client to a session, synchronizing dimensions if running,
    /// capturing an atomic VT100 formatted screen snapshot, and subscribing to live raw output.
    ///
    /// Multiple clients may attach concurrently; all receive broadcast PTY output chunks and
    /// `attached_clients` is automatically decremented when the returned [`AttachSession`] drops.
    pub fn attach(&self, params: SessionAttachParams) -> Result<AttachSession, JsonRpcError> {
        if params.cols == 0 || params.rows == 0 {
            return Err(JsonRpcError::invalid_params(format!(
                "terminal dimensions must be non-zero (got {}x{})",
                params.cols, params.rows
            )));
        }

        // Subscribe to lifecycle events BEFORE inspecting session state so exit/remove events
        // occurring during attach setup can never be missed.
        let event_rx = self.subscribe_events();
        let entry = self.lookup_entry(&params.target)?;

        // Resize the live PTY and VT100 viewport if the session is currently running.
        if !entry.is_exited() {
            let resized_pty = {
                let pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
                if let Some(pty) = pty_guard.as_ref() {
                    if let Some(master) = pty.master.as_ref() {
                        master
                            .resize(PtySize {
                                rows: params.rows,
                                cols: params.cols,
                                pixel_width: 0,
                                pixel_height: 0,
                            })
                            .map_err(|err| {
                                JsonRpcError::internal_error(format!("failed to resize PTY: {err}"))
                            })?;
                    }
                    true
                } else {
                    false
                }
            };
            if resized_pty {
                {
                    let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
                    screen.resize(params.cols, params.rows);
                }
                {
                    let mut state = entry.state.lock().expect("session state mutex poisoned");
                    state.cols = params.cols;
                    state.rows = params.rows;
                }
            }
        }

        // Subscribe to `output_tx` and capture the formatted snapshot under the same screen lock
        // so live output chunks start strictly after the snapshot with zero lost or duplicated bytes.
        let (output_rx, snapshot, cols, rows) = {
            let screen = entry.screen.lock().expect("session screen mutex poisoned");
            let output_rx = entry.output_tx.subscribe();
            let cols = screen.cols();
            let rows = screen.rows();
            let (cursor_row, cursor_col) = screen.cursor_position();
            let cursor_hidden = screen.hide_cursor();
            let data = screen.formatted_snapshot();
            let snapshot = SessionSnapshotNotification {
                session_id: entry.id.clone(),
                cols,
                rows,
                cursor_row,
                cursor_col,
                cursor_hidden,
                data,
            };
            (output_rx, snapshot, cols, rows)
        };

        let session = entry.snapshot_info();
        entry.attached_clients.fetch_add(1, Ordering::SeqCst);
        let guard = AttachClientGuard {
            counter: Arc::clone(&entry.attached_clients),
            delivery: Arc::clone(&entry.delivery),
        };

        Ok(AttachSession {
            session,
            cols,
            rows,
            snapshot,
            output_rx,
            event_rx,
            _guard: guard,
        })
    }

    /// Writes raw stdin bytes directly to a running session's PTY master without key encoding,
    /// atomically updating the session's interactive draft/paste activity tracker so automated
    /// `session.deliver` writes never interleave with active user input.
    pub fn write_raw_input(&self, id: &SessionId, bytes: &[u8]) -> Result<(), JsonRpcError> {
        if bytes.is_empty() {
            return Ok(());
        }

        let entry = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard
                .get(id)
                .cloned()
                .ok_or_else(|| JsonRpcError::session_not_found(id.as_str()))?
        };

        // Strict lock order: delivery.inner -> entry.state -> entry.pty.
        // Holding delivery.inner across the synchronous PTY write guarantees that:
        //  - user typing/paste bytes mark DraftActivity active before any delivery can slip in,
        //  - user submit/clear bytes (`\r`, `\n`, Ctrl-C/D/U) are fully flushed to the PTY
        //    before DraftActivity clears and wakes queued deliveries.
        let should_wake = {
            let mut delivery_inner = entry
                .delivery
                .inner
                .lock()
                .expect("delivery state mutex poisoned");

            if entry.is_exited() {
                return Err(JsonRpcError::session_already_exited(id.as_str()));
            }

            {
                let mut pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
                let Some(pty) = pty_guard.as_mut() else {
                    return Err(JsonRpcError::session_already_exited(id.as_str()));
                };

                pty.writer.write_all(bytes).map_err(|err| {
                    if entry.is_exited() {
                        JsonRpcError::session_already_exited(id.as_str())
                    } else {
                        JsonRpcError::internal_error(format!(
                            "failed to write raw PTY input: {err}"
                        ))
                    }
                })?;
                pty.writer.flush().map_err(|err| {
                    if entry.is_exited() {
                        JsonRpcError::session_already_exited(id.as_str())
                    } else {
                        JsonRpcError::internal_error(format!(
                            "failed to flush raw PTY input: {err}"
                        ))
                    }
                })?;
            }

            let obs = delivery_inner.draft.observe_input(bytes, Instant::now());
            obs.draft_cleared || obs.paste_ended || !delivery_inner.queue.is_empty()
        };

        if should_wake {
            entry.delivery.wake();
        }

        Ok(())
    }

    /// Returns the number of currently attached interactive clients for `target`.
    pub fn attached_client_count(&self, target: &str) -> Result<usize, JsonRpcError> {
        let entry = self.lookup_entry(target)?;
        Ok(entry.attached_clients.load(Ordering::SeqCst))
    }

    /// Returns the number of currently attached interactive clients for `id`, or `0` if unknown.
    pub fn attached_client_count_by_id(&self, id: &SessionId) -> usize {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        guard
            .get(id)
            .map(|entry| entry.attached_clients.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// Updates a session's semantic [`AgentStatus`] out-of-band (used by `wells report` hooks).
    ///
    /// Applies the exact same semantics as OSC 7501 status updates:
    /// - updates `state` and `updated_at_ms`
    /// - preserves existing `app` if `params.app` is `None`
    /// - sets `message = params.message` (clearing any stale message when `None`)
    pub fn report(&self, params: SessionReportParams) -> Result<SessionReportResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        let app = params
            .app
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty());
        let message = params
            .message
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        let session_hash = normalize_opt_string(params.session_hash);
        let task_summary = normalize_opt_string(params.task_summary);
        let choices: Vec<String> = params
            .choices
            .into_iter()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty())
            .collect();
        let (previous, current) = entry.apply_status_update(params.state, app, message, choices);
        if current.state == AgentState::Blocked {
            entry.delivery.wake();
        }
        let timestamp_ms = current.updated_at_ms;
        self.emit_event(DaemonEvent::SessionStatusChanged {
            session_id: entry.id.clone(),
            name: entry.name.clone(),
            previous,
            current: current.clone(),
            timestamp_ms,
        });
        if (session_hash.is_some() || task_summary.is_some())
            && let Some(updated_meta) = entry.apply_meta_patch(
                None,
                None,
                None,
                None,
                None,
                session_hash,
                task_summary,
                None,
            )
        {
            self.emit_event(DaemonEvent::SessionMetaUpdated {
                session_id: entry.id.clone(),
                name: entry.name.clone(),
                meta: updated_meta,
                labels: None,
                timestamp_ms,
            });
        }
        Ok(SessionReportResult {
            session_id: entry.id.clone(),
            status: current,
        })
    }

    /// Sends a quick reply to a running session's PTY stdin, clears any active attention state,
    /// and transitions its semantic status back to [`AgentState::Working`].
    pub fn quick_reply(
        &self,
        params: SessionQuickReplyParams,
    ) -> Result<SessionQuickReplyResult, JsonRpcError> {
        let payload = encode_send_payload(Some(params.text.as_str()), &[], !params.no_enter)
            .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;
        if payload.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session.quick_reply requires non-empty text when no_enter is true",
            ));
        }

        let entry = self.lookup_entry_live(&params.target)?;
        if entry.is_exited() {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        {
            let mut pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
            let Some(pty) = pty_guard.as_mut() else {
                return Err(JsonRpcError::session_already_exited(&params.target));
            };
            pty.writer.write_all(&payload).map_err(|err| {
                if entry.is_exited() {
                    JsonRpcError::session_already_exited(&params.target)
                } else {
                    JsonRpcError::internal_error(format!("failed to write to PTY stdin: {err}"))
                }
            })?;
            pty.writer.flush().map_err(|err| {
                if entry.is_exited() {
                    JsonRpcError::session_already_exited(&params.target)
                } else {
                    JsonRpcError::internal_error(format!("failed to flush PTY stdin: {err}"))
                }
            })?;
        }

        let (previous, current, changed) = {
            let mut guard = entry.state.lock().expect("session state mutex poisoned");
            guard.last_output_at = Instant::now();
            let previous = guard.status.clone();
            let changed = previous.state != AgentState::Working
                || previous.attention.is_some()
                || previous.message.is_some();
            if changed {
                guard.status.state = AgentState::Working;
                guard.status.message = None;
                guard.status.attention = None;
                guard.status.updated_at_ms = current_unix_ms();
            }
            let current = guard.status.clone();
            (previous, current, changed)
        };

        if changed {
            let timestamp_ms = current.updated_at_ms;
            self.emit_event(DaemonEvent::SessionStatusChanged {
                session_id: entry.id.clone(),
                name: entry.name.clone(),
                previous,
                current: current.clone(),
                timestamp_ms,
            });
        }

        Ok(SessionQuickReplyResult {
            session_id: entry.id.clone(),
            bytes_written: payload.len(),
            status: current,
        })
    }

    /// Scans all running `Working` sessions whose PTY output has been silent for at least
    /// `threshold` and whose trailing visible terminal lines match an explicit interactive prompt.
    ///
    /// Matching sessions are transitioned to `AgentState::Blocked` with `attention.inferred = true`
    /// and emit [`DaemonEvent::SessionStatusChanged`] (persisting via `EventSink` and triggering
    /// native notifications). Returns the number of newly flagged sessions.
    pub fn scan_stuck_sessions(&self, threshold: Duration) -> usize {
        let entries: Vec<Arc<SessionEntry>> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard.values().cloned().collect()
        };

        let mut flagged = 0usize;
        for entry in entries {
            let age = {
                let guard = entry.state.lock().expect("session state mutex poisoned");
                if !guard.process.is_running() || guard.status.state != AgentState::Working {
                    continue;
                }
                let elapsed = guard.last_output_at.elapsed();
                if elapsed < threshold {
                    continue;
                }
                elapsed
            };

            let trailing_lines: Vec<String> = {
                let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
                let (content, _, _) = screen.read_plain(Some(STUCK_TRAILING_LINES));
                content.lines().map(str::to_owned).collect()
            };

            let Some(detected) = should_infer_needs_you(
                true,
                AgentState::Working,
                age,
                Some(threshold),
                &trailing_lines,
            ) else {
                continue;
            };

            let transition = {
                let mut guard = entry.state.lock().expect("session state mutex poisoned");
                if !guard.process.is_running()
                    || guard.status.state != AgentState::Working
                    || guard.last_output_at.elapsed() < threshold
                {
                    None
                } else {
                    let now_ms = current_unix_ms();
                    let previous = guard.status.clone();
                    guard.status.state = AgentState::Blocked;
                    guard.status.message = Some(detected.reason.clone());
                    guard.status.updated_at_ms = now_ms;
                    guard.status.attention = Some(AttentionInfo {
                        reason: Some(detected.reason),
                        choices: detected.choices,
                        since_ms: now_ms,
                        inferred: true,
                    });
                    Some((previous, guard.status.clone()))
                }
            };

            if let Some((previous, current)) = transition {
                entry.delivery.wake();
                let timestamp_ms = current.updated_at_ms;
                self.emit_event(DaemonEvent::SessionStatusChanged {
                    session_id: entry.id.clone(),
                    name: entry.name.clone(),
                    previous,
                    current,
                    timestamp_ms,
                });
                flagged += 1;
            }
        }

        flagged
    }

    /// Updates mutable session metadata (`agent_kind`, `team_id`, `team_name`, `role`,
    /// `parent_session_id`, `agent_session_hash`, `task_summary`, `worktree_path`), persists the
    /// change, and emits [`DaemonEvent::SessionMetaUpdated`].
    pub fn update_meta(
        &self,
        params: SessionUpdateMetaParams,
    ) -> Result<SessionUpdateMetaResult, JsonRpcError> {
        if let Some(ref raw_hash) = params.agent_session_hash
            && raw_hash.trim().is_empty()
        {
            return Err(JsonRpcError::invalid_params(
                "agent_session_hash must not be empty",
            ));
        }

        let entry = self.lookup_entry(&params.target)?;
        let team_id = normalize_opt_string(params.team_id);
        let team_name = normalize_opt_string(params.team_name);
        let parent_session_id = self.canonical_parent_id(params.parent_session_id);
        let agent_session_hash = normalize_opt_string(params.agent_session_hash);
        let task_summary = normalize_opt_string(params.task_summary);
        let worktree_path = normalize_opt_string(params.worktree_path);

        if let Some(updated_meta) = entry.apply_meta_patch(
            params.agent_kind,
            team_id,
            team_name,
            params.role,
            parent_session_id,
            agent_session_hash,
            task_summary,
            worktree_path,
        ) {
            self.emit_event(DaemonEvent::SessionMetaUpdated {
                session_id: entry.id.clone(),
                name: entry.name.clone(),
                meta: updated_meta,
                labels: None,
                timestamp_ms: current_unix_ms(),
            });
        }

        Ok(SessionUpdateMetaResult {
            session: entry.snapshot_info(),
        })
    }

    /// Atomically sets and/or removes `key=value` labels on a session, persists the updated
    /// record, and emits [`DaemonEvent::SessionMetaUpdated`].
    pub fn update_labels(
        &self,
        params: SessionLabelParams,
    ) -> Result<SessionLabelResult, JsonRpcError> {
        if params.set.is_empty() && params.remove.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session.label requires at least one key in `set` or `remove`",
            ));
        }
        validate_labels(&params.set)?;
        for key in &params.remove {
            if let Err(reason) = validate_label_key(key) {
                return Err(JsonRpcError::invalid_params(reason));
            }
            if params.set.contains_key(key) {
                return Err(JsonRpcError::invalid_params(format!(
                    "label key {key:?} cannot be both set and removed in the same request"
                )));
            }
        }

        let entry = self.lookup_entry(&params.target)?;
        let (meta, updated_labels, changed) = entry.apply_label_patch(&params.set, &params.remove);
        if changed {
            self.emit_event(DaemonEvent::SessionMetaUpdated {
                session_id: entry.id.clone(),
                name: entry.name.clone(),
                meta,
                labels: Some(updated_labels.clone()),
                timestamp_ms: current_unix_ms(),
            });
        }

        Ok(SessionLabelResult {
            session_id: entry.id.clone(),
            address: entry.address.clone(),
            labels: updated_labels,
        })
    }

    /// Atomically adopts an exact live standalone session into a team. Team persistence is
    /// committed before the metadata event is persisted and broadcast; failures roll back both.
    pub fn adopt_session(
        &self,
        store: &TeamStore,
        params: SessionAdoptParams,
    ) -> Result<SessionAdoptResult, JsonRpcError> {
        // TeamStore performs file-backed read/modify/write. Serialize adoption operations so
        // concurrent joins cannot overwrite each other's member lists.
        let _adoption = self
            .adoption_lock
            .lock()
            .expect("session adoption mutex poisoned");
        if params.team.trim().is_empty() {
            return Err(JsonRpcError::invalid_params("team must not be empty"));
        }
        // Exact map lookup is deliberate: names and prefixes are never accepted for adoption.
        let entry = self
            .sessions
            .lock()
            .expect("sessions mutex poisoned")
            .get(&params.session_id)
            .cloned()
            .ok_or_else(|| JsonRpcError::session_not_found(params.session_id.as_str()))?;
        let mut state = entry.state.lock().expect("session state mutex poisoned");
        validate_adoptable(&state.process, &state.meta, params.session_id.as_str())?;

        let (team, previous_team, created) = if params.create_team {
            let team = store
                .create_team(&params.team, &entry.cwd, Some(entry.id.clone()), None)
                .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;
            (team, None, true)
        } else {
            validate_team_id(&params.team)
                .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;
            let team = store
                .load(&params.team)
                .map_err(|err| JsonRpcError::internal_error(err.to_string()))?
                .ok_or_else(|| JsonRpcError::invalid_params("team ID was not found"))?;
            if team.is_archived() {
                return Err(JsonRpcError::invalid_state("team is archived"));
            }
            if team.member_session_ids.contains(&entry.id) {
                return Err(JsonRpcError::invalid_state(
                    "session is already a member of this team",
                ));
            }
            let session_cwd = std::fs::canonicalize(&entry.cwd).map_err(|err| {
                JsonRpcError::invalid_params(format!("session folder is unavailable: {err}"))
            })?;
            let team_cwd = std::fs::canonicalize(&team.cwd).map_err(|err| {
                JsonRpcError::invalid_params(format!("team folder is unavailable: {err}"))
            })?;
            if session_cwd != team_cwd {
                return Err(JsonRpcError::invalid_params(
                    "session and team use different folders",
                ));
            }
            let previous = team.clone();
            let updated = store
                .add_member(&team.team_id, entry.id.clone(), false)
                .map_err(|err| JsonRpcError::internal_error(err.to_string()))?;
            (updated, Some(previous), false)
        };

        let previous_meta = state.meta.clone();
        apply_adoption_meta(
            &mut state.meta,
            &team.team_id,
            &team.name,
            team.lead_session_id.clone(),
            created,
        );
        let event = DaemonEvent::SessionMetaUpdated {
            session_id: entry.id.clone(),
            name: entry.name.clone(),
            meta: state.meta.clone(),
            labels: None,
            timestamp_ms: current_unix_ms(),
        };
        if let Err(err) = self.sink.persist_only(&event) {
            state.meta = previous_meta;
            let rollback = if created {
                store.remove_team(&team.team_id)
            } else if let Some(previous) = previous_team.as_ref() {
                store.save(previous)
            } else {
                Ok(())
            };
            if let Err(rollback_err) = rollback {
                return Err(JsonRpcError::internal_error(format!(
                    "metadata persistence failed ({err}); team rollback failed ({rollback_err})"
                )));
            }
            return Err(JsonRpcError::internal_error(format!(
                "failed to persist adopted session: {err}"
            )));
        }
        drop(state);
        let session = entry.snapshot_info();
        let _ = self.sink.tx.send(event);
        Ok(SessionAdoptResult {
            session,
            team_id: team.team_id,
            team_name: team.name,
        })
    }

    /// Blocks until the target session satisfies one of `params.states` (or defaults to
    /// `[Blocked, Done, Error, Exited]` when empty) without polling or TOCTOU races.
    ///
    /// Subscribes to the daemon event bus *before* inspecting current session state so rapid
    /// transitions can never be missed. Returns `-32005` (`TIMEOUT`) if `params.timeout_ms`
    /// elapses first, or `-32001` (`SESSION_NOT_FOUND`) if the session is removed while waiting.
    pub async fn wait(&self, params: SessionWaitParams) -> Result<SessionWaitResult, JsonRpcError> {
        let conditions: Vec<WaitCondition> = if params.states.is_empty() {
            DEFAULT_WAIT_CONDITIONS.to_vec()
        } else {
            params.states
        };

        // CRITICAL: Subscribe BEFORE resolving/inspecting session state (zero TOCTOU race).
        let mut rx = self.subscribe_events();

        let entry = self.lookup_entry(&params.target)?;
        let session_id = entry.id.clone();

        let initial = entry.snapshot_info();
        if let Some(matched) = match_wait_conditions(&conditions, &initial.process, &initial.status)
        {
            return Ok(SessionWaitResult {
                session: initial,
                matched,
            });
        }

        let deadline = params
            .timeout_ms
            .map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));

        loop {
            let recv_result = match deadline {
                Some(dl) => match tokio::time::timeout_at(dl, rx.recv()).await {
                    Ok(res) => res,
                    Err(_) => {
                        return Err(JsonRpcError::timeout(format!(
                            "timed out after {}ms waiting for session {} to match [{}]",
                            params.timeout_ms.unwrap_or(0),
                            params.target,
                            format_wait_conditions(&conditions)
                        )));
                    }
                },
                None => rx.recv().await,
            };

            match recv_result {
                Ok(event) => {
                    if !event_matches_filter(&event, Some(&session_id)) {
                        continue;
                    }
                    match event {
                        DaemonEvent::SessionRemoved { .. } => {
                            return Err(JsonRpcError::session_not_found(&params.target));
                        }
                        DaemonEvent::SessionStatusChanged { current, .. } => {
                            let info = entry.snapshot_info();
                            if let Some(matched) =
                                match_wait_conditions(&conditions, &info.process, &info.status)
                            {
                                return Ok(SessionWaitResult {
                                    session: info,
                                    matched,
                                });
                            }
                            if let Some(matched) =
                                match_agent_state_condition(&conditions, current.state)
                            {
                                return Ok(SessionWaitResult {
                                    session: info,
                                    matched,
                                });
                            }
                        }
                        DaemonEvent::SessionMetaUpdated { .. } => {}
                        DaemonEvent::SessionExited { .. } | DaemonEvent::SessionSpawned { .. } => {
                            let info = entry.snapshot_info();
                            if let Some(matched) =
                                match_wait_conditions(&conditions, &info.process, &info.status)
                            {
                                return Ok(SessionWaitResult {
                                    session: info,
                                    matched,
                                });
                            }
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // A slow subscriber dropped buffered events: verify the session still exists
                    // and immediately re-check live state so no transition is ever lost.
                    if !self.contains_session(&session_id) {
                        return Err(JsonRpcError::session_not_found(&params.target));
                    }
                    let info = entry.snapshot_info();
                    if let Some(matched) =
                        match_wait_conditions(&conditions, &info.process, &info.status)
                    {
                        return Ok(SessionWaitResult {
                            session: info,
                            matched,
                        });
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(JsonRpcError::internal_error("daemon event bus closed"));
                }
            }
        }
    }

    /// Queries or toggles automatic draft-safe parent notifications for a parent session
    /// (F38, ADR-0022).
    pub fn parent_notify(
        &self,
        params: SessionParentNotifyParams,
    ) -> Result<SessionParentNotifyResult, JsonRpcError> {
        let entry = self.lookup_entry(&params.target)?;
        let (enabled, quiet_ms) = {
            let mut state = entry.state.lock().expect("session state mutex poisoned");
            if let Some(flag) = params.enabled {
                state.parent_notify_enabled = flag;
            }
            if let Some(q) = params.quiet_ms {
                state.parent_notify_quiet_ms = q;
            }
            (state.parent_notify_enabled, state.parent_notify_quiet_ms)
        };
        Ok(SessionParentNotifyResult {
            session_id: entry.id.clone(),
            enabled,
            quiet_ms,
        })
    }

    /// Queries or updates explicit crash/restart preservation opt-in and user-configured
    /// recovery command for a session (F39, ADR-0023).
    pub fn preserve(
        &self,
        params: SessionPreserveParams,
    ) -> Result<SessionPreserveResult, JsonRpcError> {
        let mut warnings = Vec::new();
        let validated_resume_cmd: Option<String> = match params.resume_cmd {
            Some(raw) => {
                let tokens = parse_command_tokens(&raw).map_err(JsonRpcError::invalid_params)?;
                let path_env = std::env::var("PATH").ok();
                if !resolve_executable_in_path(&tokens[0], path_env.as_deref()) {
                    warnings.push(format!(
                        "configured resume command executable {:?} was not found on PATH",
                        tokens[0]
                    ));
                }
                Some(raw.trim().to_owned())
            }
            None => None,
        };

        let effective_preserve_opt = match (params.preserved, validated_resume_cmd.is_some()) {
            (Some(flag), _) => Some(flag),
            (None, true) => Some(true),
            (None, false) => None,
        };

        // 1. Live session lookup first.
        if let Ok(entry) = self.lookup_entry(&params.target) {
            let now_ms = current_unix_ms();
            let (preserved, last_cwd, recovery_command, recovery_source, manual_terminated) = {
                let mut st = entry.state.lock().expect("session state mutex poisoned");
                if let Some(flag) = effective_preserve_opt {
                    st.preserved = flag;
                }
                if params.clear_resume_cmd {
                    st.recovery_command = None;
                    if st.recovery_source == Some(RecoverySource::UserExplicit) {
                        st.recovery_source = None;
                    }
                } else if let Some(ref cmd) = validated_resume_cmd {
                    st.recovery_command = Some(cmd.clone());
                    st.recovery_source = Some(RecoverySource::UserExplicit);
                }
                (
                    st.preserved,
                    st.last_cwd.clone(),
                    st.recovery_command.clone(),
                    st.recovery_source,
                    st.manual_terminated,
                )
            };

            if let Some(ref rstore) = self.recovery_store {
                rstore
                    .update_live(&entry.id, |rec| {
                        rec.preserved = preserved;
                        rec.last_cwd = Some(last_cwd.clone());
                        rec.recovery_command = recovery_command.clone();
                        rec.recovery_source = recovery_source;
                        rec.updated_at_ms = now_ms;
                    })
                    .map_err(|err| {
                        JsonRpcError::internal_error(format!(
                            "failed to persist preservation record: {err}"
                        ))
                    })?;
            }

            return Ok(SessionPreserveResult {
                session_id: entry.id.clone(),
                address: entry.address.clone(),
                name: entry.name.clone(),
                preserved,
                last_cwd,
                recovery_command,
                recovery_source,
                manual_terminated,
                recovered_from_session_id: entry.recovered_from_session_id.clone(),
                warnings,
            });
        }

        // 2. Fallback to persisted historical recovery records (allows inspecting or opting out
        //    a preserved session that already exited or survived a restart).
        let Some(ref rstore) = self.recovery_store else {
            return Err(JsonRpcError::session_not_found(&params.target));
        };
        let scan = rstore.scan().map_err(|err| {
            JsonRpcError::internal_error(format!("failed to scan recovery records: {err}"))
        })?;
        let found = resolve_recovery_record(&scan.records, &params.target)?;
        let target_id = found.session_id.clone();
        let now_ms = current_unix_ms();

        let updated = if effective_preserve_opt.is_some()
            || params.clear_resume_cmd
            || validated_resume_cmd.is_some()
        {
            rstore
                .update_persisted(&target_id, |rec| {
                    if let Some(flag) = effective_preserve_opt {
                        rec.preserved = flag;
                    }
                    if params.clear_resume_cmd {
                        rec.recovery_command = None;
                        if rec.recovery_source == Some(RecoverySource::UserExplicit) {
                            rec.recovery_source = None;
                        }
                    } else if let Some(ref cmd) = validated_resume_cmd {
                        rec.recovery_command = Some(cmd.clone());
                        rec.recovery_source = Some(RecoverySource::UserExplicit);
                    }
                    rec.updated_at_ms = now_ms;
                })
                .map_err(|err| {
                    JsonRpcError::internal_error(format!(
                        "failed to update persisted preservation record: {err}"
                    ))
                })?
                .unwrap_or_else(|| found.clone())
        } else {
            found.clone()
        };

        Ok(SessionPreserveResult {
            session_id: updated.session_id.clone(),
            address: updated.address.clone(),
            name: updated.name.clone(),
            preserved: updated.preserved,
            last_cwd: updated.effective_last_cwd().to_owned(),
            recovery_command: updated.recovery_command.clone(),
            recovery_source: updated.recovery_source,
            manual_terminated: updated.manual_terminated,
            recovered_from_session_id: updated.recovered_from_session_id.clone(),
            warnings,
        })
    }

    /// Evaluates persisted preserved sessions through trust validation and stale-directory
    /// fallback, enforces idempotent duplicate-start protection via `recovery_lock`, and rebuilds
    /// eligible sessions (or returns a plan when `params.dry_run == true`) (F39, ADR-0023).
    pub fn recover(
        &self,
        params: SessionRecoverParams,
    ) -> Result<SessionRecoverResult, JsonRpcError> {
        let _guard = self
            .recovery_lock
            .lock()
            .expect("recovery lock mutex poisoned");

        let mut result = SessionRecoverResult {
            dry_run: params.dry_run,
            recovered: Vec::new(),
            skipped: Vec::new(),
            warnings: Vec::new(),
        };

        let Some(ref rstore) = self.recovery_store else {
            return Ok(result);
        };

        let scan = rstore.scan().map_err(|err| {
            JsonRpcError::internal_error(format!("failed to scan recovery records: {err}"))
        })?;
        for (path, err) in scan.invalid {
            result.warnings.push(format!(
                "skipped unreadable recovery record {}: {err}",
                path.display()
            ));
        }

        let candidates: Vec<RecoveryRecord> = match params.target.as_deref() {
            Some(target) => {
                // If target matches an already-running live session that isn't in recovery_store,
                // report a clean structured skip rather than a confusing not-found error.
                if let Ok(entry) = self.lookup_entry(target) {
                    if let Some(rec) = scan.records.iter().find(|r| r.session_id == entry.id) {
                        vec![rec.clone()]
                    } else {
                        let is_live = !entry.is_exited();
                        let reason = if is_live {
                            RecoverySkipReason::AlreadyRunning
                        } else {
                            RecoverySkipReason::NotPreserved
                        };
                        let detail = if is_live {
                            format!("session {} is already running", entry.id)
                        } else {
                            "session was not explicitly marked preserved".to_owned()
                        };
                        result.skipped.push(SkippedRecoveryInfo {
                            session_id: entry.id.clone(),
                            name: entry.name.clone(),
                            reason,
                            detail,
                        });
                        return Ok(result);
                    }
                } else {
                    vec![resolve_recovery_record(&scan.records, target)?.clone()]
                }
            }
            None => scan.records,
        };

        // Snapshot currently active session IDs and active recovered source IDs to guarantee
        // idempotent duplicate-start protection across concurrent or repeated recovery calls.
        let (mut active_session_ids, mut active_recovered_sources) = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            let mut active = HashSet::new();
            let mut sources = HashSet::new();
            for entry in guard.values() {
                if !entry.is_exited() {
                    active.insert(entry.id.clone());
                    if let Some(ref src) = entry.recovered_from_session_id {
                        sources.insert(src.clone());
                    }
                }
            }
            (active, sources)
        };

        let mut ctx = RecoveryValidationContext::from_env(
            active_session_ids.clone(),
            active_recovered_sources.clone(),
            rstore.daemon_pid(),
            params.include_exited,
        );

        for record in &candidates {
            ctx.active_session_ids = active_session_ids.clone();
            ctx.active_recovered_sources = active_recovered_sources.clone();

            match validate_recovery_plan(record, &ctx) {
                RecoveryDecision::Skip {
                    reason,
                    detail,
                    warnings,
                } => {
                    result.warnings.extend(warnings);
                    result.skipped.push(SkippedRecoveryInfo {
                        session_id: record.session_id.clone(),
                        name: record.name.clone(),
                        reason,
                        detail,
                    });
                }
                RecoveryDecision::Recover(mut plan) => {
                    if params.dry_run {
                        result.warnings.extend(plan.warnings.iter().cloned());
                        result.recovered.push(RecoveredSessionInfo {
                            source_session_id: plan.source_session_id,
                            new_session_id: None,
                            address: None,
                            name: plan.name,
                            cwd: plan.cwd,
                            original_cwd: plan.original_cwd,
                            command: plan.command,
                            source: plan.source,
                            warnings: plan.warnings,
                        });
                        continue;
                    }

                    let resolved_name =
                        self.resolve_recovered_name(plan.name.as_deref(), &mut plan.warnings);
                    let spawn_params = SessionSpawnParams {
                        name: resolved_name.clone(),
                        command: plan.command.clone(),
                        cwd: Some(plan.cwd.clone()),
                        env: BTreeMap::new(),
                        cols: Some(record.cols),
                        rows: Some(record.rows),
                        agent_kind: record.meta.agent_kind.clone(),
                        team_id: record.meta.team_id.clone(),
                        team_name: record.meta.team_name.clone(),
                        role: Some(record.meta.role),
                        parent_session_id: record.meta.parent_session_id.clone(),
                        agent_session_hash: record.meta.agent_session_hash.clone(),
                        task_summary: record.meta.task_summary.clone(),
                        worktree_path: record.meta.worktree_path.clone(),
                        labels: record.labels.clone(),
                    };

                    match self.spawn_with_recovery(
                        spawn_params,
                        Some(record.session_id.clone()),
                        true,
                        record.recovery_command.clone(),
                        Some(plan.source),
                    ) {
                        Ok(spawned) => {
                            let new_id = spawned.session.id.clone();
                            let now_ms = current_unix_ms();
                            let _ = rstore.update_persisted(&record.session_id, |rec| {
                                rec.recovered_into_session_id = Some(new_id.clone());
                                rec.updated_at_ms = now_ms;
                            });
                            active_session_ids.insert(new_id.clone());
                            active_recovered_sources.insert(record.session_id.clone());

                            result.warnings.extend(plan.warnings.iter().cloned());
                            result.recovered.push(RecoveredSessionInfo {
                                source_session_id: plan.source_session_id,
                                new_session_id: Some(new_id),
                                address: spawned.session.address,
                                name: spawned.session.name,
                                cwd: plan.cwd,
                                original_cwd: plan.original_cwd,
                                command: plan.command,
                                source: plan.source,
                                warnings: plan.warnings,
                            });
                        }
                        Err(err) => {
                            let detail =
                                format!("failed to spawn recovered session: {}", err.message);
                            result.warnings.push(detail.clone());
                            result.skipped.push(SkippedRecoveryInfo {
                                session_id: record.session_id.clone(),
                                name: record.name.clone(),
                                reason: RecoverySkipReason::InvalidCommand,
                                detail,
                            });
                        }
                    }
                }
            }
        }

        Ok(result)
    }

    /// Performs automatic crash/restart recovery for explicitly preserved sessions on daemon
    /// startup unless `WELLS_DISABLE_AUTO_RECOVERY=1` is set (F39, ADR-0023).
    pub fn recover_on_startup(&self) -> Option<SessionRecoverResult> {
        if auto_recovery_disabled_from_env() {
            return None;
        }
        match self.recover(SessionRecoverParams::default()) {
            Ok(res) => {
                if !res.recovered.is_empty() {
                    eprintln!(
                        "wells: automatically recovered {} preserved session(s) on startup",
                        res.recovered.len()
                    );
                }
                for warn in &res.warnings {
                    eprintln!("wells: recovery warning: {warn}");
                }
                Some(res)
            }
            Err(err) => {
                eprintln!("wells: startup recovery failed: {}", err.message);
                None
            }
        }
    }

    fn resolve_recovered_name(
        &self,
        preferred: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> Option<String> {
        let base = preferred?;
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let name_taken = |cand: &str| {
            guard
                .values()
                .any(|entry| entry.name.as_deref() == Some(cand))
        };
        if !name_taken(base) {
            return Some(base.to_owned());
        }
        let first_fallback = format!("{base}-recovered");
        if !name_taken(&first_fallback) {
            warnings.push(format!(
                "session name {base:?} is already in use; recovered as {first_fallback:?}"
            ));
            return Some(first_fallback);
        }
        for idx in 2..=64 {
            let cand = format!("{base}-recovered-{idx}");
            if !name_taken(&cand) {
                warnings.push(format!(
                    "session name {base:?} is already in use; recovered as {cand:?}"
                ));
                return Some(cand);
            }
        }
        warnings.push(format!(
            "session name {base:?} is already in use; recovered without a name"
        ));
        None
    }

    /// Resolves parent notification eligibility for a child session event.
    ///
    /// Returns `Some(ParentNotifyTarget)` only when `child_id` has a `parent_session_id`,
    /// that parent session is currently live (not exited), and `parent_notify_enabled == true`.
    pub(crate) fn parent_notification_target(
        &self,
        child_id: &SessionId,
    ) -> Option<ParentNotifyTarget> {
        let (parent_id, child_address, child_name, parent_entry) = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            let child_entry = guard.get(child_id)?;
            let parent_id = {
                let st = child_entry
                    .state
                    .lock()
                    .expect("session state mutex poisoned");
                st.meta.parent_session_id.clone()?
            };
            let parent_entry = guard.get(&parent_id)?.clone();
            (
                parent_id,
                child_entry.address.clone(),
                child_entry.name.clone(),
                parent_entry,
            )
        };

        let (enabled, quiet_ms) = {
            let st = parent_entry
                .state
                .lock()
                .expect("session state mutex poisoned");
            if st.process.is_exited() || !st.parent_notify_enabled {
                return None;
            }
            (st.parent_notify_enabled, st.parent_notify_quiet_ms)
        };

        if !enabled {
            return None;
        }

        Some(ParentNotifyTarget {
            parent_id,
            quiet_ms,
            child_address,
            child_name,
        })
    }

    /// Supervises a set of child sessions (explicit `targets` or all children of `parent`)
    /// with `--all` / `--any` semantics, optional output condition matching (substring or regex),
    /// periodic timed progress reports, timeout deadline, verifiable `killpg` interrupts, and
    /// optional parent-notification toggle (F38, ADR-0022).
    pub async fn supervise(
        &self,
        params: SessionSuperviseParams,
    ) -> Result<SessionSuperviseResult, JsonRpcError> {
        let supervision_id = match params.supervision_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(JsonRpcError::invalid_params(
                        "supervision_id must not be empty when provided",
                    ));
                }
                trimmed.to_owned()
            }
            None => next_supervision_id(),
        };

        if params.report_interval_ms == Some(0) {
            return Err(JsonRpcError::invalid_params(
                "report_interval_ms must be greater than 0",
            ));
        }

        let compiled_output = match params.output_match.as_ref() {
            Some(cond) => Some(CompiledOutputCondition::compile(cond)?),
            None => None,
        };

        let conditions: Vec<WaitCondition> = if params.states.is_empty() {
            DEFAULT_SUPERVISE_CONDITIONS.to_vec()
        } else {
            params.states
        };

        // CRITICAL: Subscribe BEFORE resolving/inspecting session state (zero TOCTOU race).
        let mut event_rx = self.subscribe_events();

        let explicit_parent_entry = match params.parent.as_deref() {
            Some(parent_target) => Some(self.lookup_entry(parent_target)?),
            None => None,
        };

        let target_entries = self.resolve_supervise_targets(
            &params.targets,
            explicit_parent_entry.as_ref(),
            params.parent.as_deref(),
        )?;

        let watched_ids: HashSet<SessionId> = target_entries.iter().map(|e| e.id.clone()).collect();
        let target_id_list: Vec<SessionId> = target_entries.iter().map(|e| e.id.clone()).collect();

        // Determine resolved parent session ID (explicit `--parent` or shared parent of all targets).
        let resolved_parent_id: Option<SessionId> = explicit_parent_entry
            .as_ref()
            .map(|e| e.id.clone())
            .or_else(|| {
                let mut distinct: HashSet<Option<SessionId>> = HashSet::new();
                for entry in &target_entries {
                    let st = entry.state.lock().expect("session state mutex poisoned");
                    distinct.insert(st.meta.parent_session_id.clone());
                }
                if distinct.len() == 1 {
                    distinct.into_iter().next().flatten()
                } else {
                    None
                }
            });

        // Apply optional `notify_parent` toggle to explicit parent and any live parents of watched children.
        if let Some(enabled) = params.notify_parent {
            let mut parent_ids: HashSet<SessionId> = HashSet::new();
            if let Some(ref pid) = resolved_parent_id {
                parent_ids.insert(pid.clone());
            }
            for entry in &target_entries {
                let st = entry.state.lock().expect("session state mutex poisoned");
                if let Some(ref pid) = st.meta.parent_session_id {
                    parent_ids.insert(pid.clone());
                }
            }
            let parent_entries: Vec<Arc<SessionEntry>> = {
                let guard = self.sessions.lock().expect("sessions mutex poisoned");
                parent_ids
                    .iter()
                    .filter_map(|pid| guard.get(pid).cloned())
                    .collect()
            };
            for p_entry in parent_entries {
                let mut st = p_entry.state.lock().expect("session state mutex poisoned");
                st.parent_notify_enabled = enabled;
            }
        }

        // Register active supervision so `session.supervise_cancel` can cancel/interrupt it.
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<Option<InterruptReport>>();
        let cancelling = Arc::new(AtomicBool::new(false));
        {
            let mut sup_guard = self
                .supervisions
                .lock()
                .expect("supervisions mutex poisoned");
            if sup_guard.contains_key(&supervision_id) {
                return Err(JsonRpcError::invalid_state(format!(
                    "supervision_id {supervision_id:?} is already active"
                )));
            }
            sup_guard.insert(
                supervision_id.clone(),
                ActiveSupervision {
                    targets: target_id_list,
                    cancelling: Arc::clone(&cancelling),
                    cancel_tx,
                },
            );
        }
        let _registry_guard = SupervisionRegistryGuard {
            supervisions: Arc::clone(&self.supervisions),
            supervision_id: supervision_id.clone(),
        };

        // Subscribe to per-child PTY output streams BEFORE initial output scan so no bytes are missed.
        let (mut out_rx, _output_guard) = if compiled_output.is_some() {
            let (tx, rx) = mpsc::channel::<()>(64);
            let mut handles = Vec::with_capacity(target_entries.len());
            for entry in &target_entries {
                let mut child_out_rx = entry.output_tx.subscribe();
                let wake_tx = tx.clone();
                handles.push(tokio::spawn(async move {
                    while let Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) =
                        child_out_rx.recv().await
                    {
                        let _ = wake_tx.try_send(());
                    }
                }));
            }
            (Some(rx), OutputWatchersGuard { handles })
        } else {
            (None, OutputWatchersGuard { handles: vec![] })
        };

        let started_at = Instant::now();
        let mut reports = Vec::new();

        // Initial zero-TOCTOU evaluation before entering event loop.
        let initial_children = snapshot_supervise_children(&target_entries, &conditions);
        let initial_output_match = compiled_output
            .as_ref()
            .and_then(|c| scan_supervise_output_match(&target_entries, c));
        if let Some(decision) = evaluate_supervision(
            params.mode,
            &conditions,
            &initial_children,
            initial_output_match,
        ) {
            return Ok(SessionSuperviseResult {
                supervision_id,
                status: decision.status,
                mode: params.mode,
                parent_session_id: resolved_parent_id,
                elapsed_ms: started_at.elapsed().as_millis() as u64,
                trigger_session_id: decision.trigger_session_id,
                output_match: decision.output_match,
                children: initial_children,
                reports,
                interrupt: None,
                reason: decision.reason,
            });
        }

        let deadline = params
            .timeout_ms
            .map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
        let mut report_ticker = params.report_interval_ms.map(|ms| {
            let mut ticker = tokio::time::interval(Duration::from_millis(ms));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker
        });
        if let Some(ref mut ticker) = report_ticker {
            // Skip immediate tick at t=0; first report fires after `report_interval_ms`.
            ticker.tick().await;
        }

        loop {
            enum LoopEvent {
                Cancelled(Option<InterruptReport>),
                TimedOut,
                ReportTick,
                DaemonEvent(Box<Result<DaemonEvent, broadcast::error::RecvError>>),
                OutputTick,
            }

            let ev = tokio::select! {
                biased;
                res = &mut cancel_rx => {
                    LoopEvent::Cancelled(res.ok().flatten())
                }
                _ = async {
                    if let Some(dl) = deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    LoopEvent::TimedOut
                }
                _ = async {
                    if let Some(ref mut ticker) = report_ticker {
                        ticker.tick().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    LoopEvent::ReportTick
                }
                recv = event_rx.recv() => {
                    LoopEvent::DaemonEvent(Box::new(recv))
                }
                Some(()) = async {
                    if let Some(ref mut rx) = out_rx {
                        rx.recv().await
                    } else {
                        std::future::pending::<Option<()>>().await
                    }
                } => {
                    LoopEvent::OutputTick
                }
            };

            match ev {
                LoopEvent::Cancelled(interrupt) => {
                    let children = snapshot_supervise_children(&target_entries, &conditions);
                    let reason = if let Some(ref rep) = interrupt {
                        if rep.all_terminated {
                            "supervision cancelled and all watched children verified terminated"
                                .to_owned()
                        } else {
                            "supervision cancelled; some watched children remain running".to_owned()
                        }
                    } else {
                        "supervision cancelled".to_owned()
                    };
                    return Ok(SessionSuperviseResult {
                        supervision_id,
                        status: SuperviseStatus::Interrupted,
                        mode: params.mode,
                        parent_session_id: resolved_parent_id,
                        elapsed_ms: started_at.elapsed().as_millis() as u64,
                        trigger_session_id: None,
                        output_match: None,
                        children,
                        reports,
                        interrupt,
                        reason: Some(reason),
                    });
                }
                LoopEvent::TimedOut => {
                    if cancelling.load(Ordering::Acquire) {
                        let interrupt = cancel_rx.await.ok().flatten();
                        let children = snapshot_supervise_children(&target_entries, &conditions);
                        return Ok(SessionSuperviseResult {
                            supervision_id,
                            status: SuperviseStatus::Interrupted,
                            mode: params.mode,
                            parent_session_id: resolved_parent_id,
                            elapsed_ms: started_at.elapsed().as_millis() as u64,
                            trigger_session_id: None,
                            output_match: None,
                            children,
                            reports,
                            interrupt,
                            reason: Some("supervision cancelled".to_owned()),
                        });
                    }
                    let interrupt = if params.interrupt_on_timeout {
                        let grace_ms = params.interrupt_grace_ms.unwrap_or(DEFAULT_KILL_GRACE_MS);
                        Some(
                            interrupt_supervise_entries(
                                &target_entries,
                                grace_ms,
                                params.force_interrupt,
                            )
                            .await,
                        )
                    } else {
                        None
                    };
                    let children = snapshot_supervise_children(&target_entries, &conditions);
                    let timeout_ms = params.timeout_ms.unwrap_or(0);
                    let reason = match &interrupt {
                        Some(rep) if rep.all_terminated => format!(
                            "timed out after {timeout_ms}ms; all watched children verified terminated"
                        ),
                        Some(_) => format!(
                            "timed out after {timeout_ms}ms; child interrupt completed with remaining live process group(s)"
                        ),
                        None => format!("timed out after {timeout_ms}ms"),
                    };
                    return Ok(SessionSuperviseResult {
                        supervision_id,
                        status: SuperviseStatus::TimedOut,
                        mode: params.mode,
                        parent_session_id: resolved_parent_id,
                        elapsed_ms: started_at.elapsed().as_millis() as u64,
                        trigger_session_id: None,
                        output_match: None,
                        children,
                        reports,
                        interrupt,
                        reason: Some(reason),
                    });
                }
                LoopEvent::ReportTick => {
                    if cancelling.load(Ordering::Acquire) {
                        continue;
                    }
                    let children = snapshot_supervise_children(&target_entries, &conditions);
                    reports.push(build_progress_report(
                        started_at.elapsed().as_millis() as u64,
                        current_unix_ms(),
                        &children,
                    ));
                }
                LoopEvent::DaemonEvent(boxed) => match *boxed {
                    Ok(event) => {
                        if cancelling.load(Ordering::Acquire)
                            || !watched_ids.contains(event.session_id())
                        {
                            continue;
                        }
                        let children = snapshot_supervise_children(&target_entries, &conditions);
                        let output_match = compiled_output
                            .as_ref()
                            .and_then(|c| scan_supervise_output_match(&target_entries, c));
                        if let Some(decision) =
                            evaluate_supervision(params.mode, &conditions, &children, output_match)
                        {
                            return Ok(SessionSuperviseResult {
                                supervision_id,
                                status: decision.status,
                                mode: params.mode,
                                parent_session_id: resolved_parent_id,
                                elapsed_ms: started_at.elapsed().as_millis() as u64,
                                trigger_session_id: decision.trigger_session_id,
                                output_match: decision.output_match,
                                children,
                                reports,
                                interrupt: None,
                                reason: decision.reason,
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if cancelling.load(Ordering::Acquire) {
                            continue;
                        }
                        let children = snapshot_supervise_children(&target_entries, &conditions);
                        let output_match = compiled_output
                            .as_ref()
                            .and_then(|c| scan_supervise_output_match(&target_entries, c));
                        if let Some(decision) =
                            evaluate_supervision(params.mode, &conditions, &children, output_match)
                        {
                            return Ok(SessionSuperviseResult {
                                supervision_id,
                                status: decision.status,
                                mode: params.mode,
                                parent_session_id: resolved_parent_id,
                                elapsed_ms: started_at.elapsed().as_millis() as u64,
                                trigger_session_id: decision.trigger_session_id,
                                output_match: decision.output_match,
                                children,
                                reports,
                                interrupt: None,
                                reason: decision.reason,
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(JsonRpcError::internal_error("daemon event bus closed"));
                    }
                },
                LoopEvent::OutputTick => {
                    if cancelling.load(Ordering::Acquire) {
                        continue;
                    }
                    let children = snapshot_supervise_children(&target_entries, &conditions);
                    let output_match = compiled_output
                        .as_ref()
                        .and_then(|c| scan_supervise_output_match(&target_entries, c));
                    if let Some(decision) =
                        evaluate_supervision(params.mode, &conditions, &children, output_match)
                    {
                        return Ok(SessionSuperviseResult {
                            supervision_id,
                            status: decision.status,
                            mode: params.mode,
                            parent_session_id: resolved_parent_id,
                            elapsed_ms: started_at.elapsed().as_millis() as u64,
                            trigger_session_id: decision.trigger_session_id,
                            output_match: decision.output_match,
                            children,
                            reports,
                            interrupt: None,
                            reason: decision.reason,
                        });
                    }
                }
            }
        }
    }

    /// Cancels a specific active supervision (`params.supervision_id = Some(...)`) or all active
    /// supervisions (`None`), optionally terminating still-running watched children via `killpg`
    /// and returning verifiable termination proof (F38, ADR-0022).
    pub async fn supervise_cancel(
        &self,
        params: SessionSuperviseCancelParams,
    ) -> Result<SessionSuperviseCancelResult, JsonRpcError> {
        let requested_id = match params.supervision_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(JsonRpcError::invalid_params(
                        "supervision_id must not be empty when provided",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let drained: Vec<(String, ActiveSupervision)> = {
            let mut sup_guard = self
                .supervisions
                .lock()
                .expect("supervisions mutex poisoned");
            let drained: Vec<(String, ActiveSupervision)> = match requested_id {
                Some(id) => sup_guard
                    .remove(&id)
                    .map(|sup| vec![(id, sup)])
                    .unwrap_or_default(),
                None => sup_guard.drain().collect(),
            };
            // Mark cancelling BEFORE terminating any child so the waiting supervise loop never
            // mistakes cancel-induced `SessionExited` events for an ordinary child failure.
            for (_, sup) in &drained {
                sup.cancelling.store(true, Ordering::Release);
            }
            drained
        };

        let mut cancelled_ids: Vec<String> = drained.iter().map(|(id, _)| id.clone()).collect();
        cancelled_ids.sort();
        let cancelled_count = cancelled_ids.len();

        let overall_interrupt = if params.interrupt_children && !drained.is_empty() {
            let mut seen = HashSet::new();
            let mut unique_ids = Vec::new();
            for (_, sup) in &drained {
                for sid in &sup.targets {
                    if seen.insert(sid.clone()) {
                        unique_ids.push(sid.clone());
                    }
                }
            }
            let entries: Vec<Arc<SessionEntry>> = {
                let guard = self.sessions.lock().expect("sessions mutex poisoned");
                unique_ids
                    .iter()
                    .filter_map(|sid| guard.get(sid).cloned())
                    .collect()
            };
            let grace_ms = params.grace_ms.unwrap_or(DEFAULT_KILL_GRACE_MS);
            Some(interrupt_supervise_entries(&entries, grace_ms, params.force).await)
        } else {
            None
        };

        for (_, sup) in drained {
            let per_sup_report = overall_interrupt.as_ref().map(|overall| {
                let target_set: HashSet<&SessionId> = sup.targets.iter().collect();
                let filtered: Vec<ChildInterruptResult> = overall
                    .children
                    .iter()
                    .filter(|c| target_set.contains(&c.session_id))
                    .cloned()
                    .collect();
                summarize_interrupt_report(overall.requested, filtered)
            });
            let _ = sup.cancel_tx.send(per_sup_report);
        }

        Ok(SessionSuperviseCancelResult {
            cancelled_ids,
            cancelled_count,
            interrupt: overall_interrupt,
        })
    }

    fn resolve_supervise_targets(
        &self,
        explicit_targets: &[String],
        parent_entry: Option<&Arc<SessionEntry>>,
        parent_label: Option<&str>,
    ) -> Result<Vec<Arc<SessionEntry>>, JsonRpcError> {
        if !explicit_targets.is_empty() {
            let mut seen = HashSet::new();
            let mut entries = Vec::with_capacity(explicit_targets.len());
            for raw in explicit_targets {
                let entry = self.lookup_entry(raw)?;
                if seen.insert(entry.id.clone()) {
                    entries.push(entry);
                }
            }
            return Ok(entries);
        }

        let Some(parent) = parent_entry else {
            return Err(JsonRpcError::invalid_params(
                "session.supervise requires at least one target or a parent session",
            ));
        };

        let mut children: Vec<(u64, Arc<SessionEntry>)> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard
                .values()
                .filter_map(|entry| {
                    let is_child = {
                        let st = entry.state.lock().expect("session state mutex poisoned");
                        st.meta.parent_session_id.as_ref() == Some(&parent.id)
                    };
                    is_child.then(|| (entry.created_seq, Arc::clone(entry)))
                })
                .collect()
        };
        children.sort_by_key(|(seq, _)| *seq);

        if children.is_empty() {
            return Err(JsonRpcError::invalid_params(format!(
                "no child sessions found for parent {}",
                parent_label.unwrap_or(parent.id.as_str())
            )));
        }

        Ok(children.into_iter().map(|(_, entry)| entry).collect())
    }

    /// Terminates a running session's process group via `SIGTERM` -> grace -> `SIGKILL`.
    ///
    /// Returns [`wells_protocol::error_code::SESSION_ALREADY_EXITED`] (`-32003`) if the session
    /// has already exited.
    pub async fn kill(&self, params: SessionKillParams) -> Result<SessionKillResult, JsonRpcError> {
        let entry = self.lookup_entry_live(&params.target)?;
        if entry.is_exited() && !is_process_group_alive(entry.pgid) {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        // Mark manually terminated BEFORE sending SIGTERM so the waiter thread and future
        // daemon restarts never resurrect an explicitly killed preserved session (F39).
        {
            let mut st = entry.state.lock().expect("session state mutex poisoned");
            st.manual_terminated = true;
        }
        if let Some(ref rstore) = self.recovery_store {
            let now_ms = current_unix_ms();
            let _ = rstore.update_live(&entry.id, |rec| {
                rec.manual_terminated = true;
                rec.updated_at_ms = now_ms;
            });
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
            {
                let mut st = entry.state.lock().expect("session state mutex poisoned");
                st.manual_terminated = true;
            }
            if let Some(ref rstore) = self.recovery_store {
                let now_ms = current_unix_ms();
                let _ = rstore.update_live(&entry.id, |rec| {
                    rec.manual_terminated = true;
                    rec.updated_at_ms = now_ms;
                });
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

        self.emit_event(DaemonEvent::SessionRemoved {
            session_id: entry.id.clone(),
            name: entry.name.clone(),
            timestamp_ms: current_unix_ms(),
        });

        Ok(SessionRemoveResult {
            session_id: entry.id.clone(),
            removed: true,
        })
    }

    /// Terminates all active session process groups cleanly during daemon shutdown.
    ///
    /// Sends `SIGTERM` to all live process groups concurrently, waits up to the grace window,
    /// and escalates any stubborn process groups to `SIGKILL` so zero orphan children survive.
    pub async fn shutdown_all(&self, force: bool) -> Result<(), CoreError> {
        let active: Vec<Arc<SessionEntry>> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard
                .values()
                .filter(|entry| !entry.is_fully_terminated())
                .cloned()
                .collect()
        };

        if active.is_empty() {
            return Ok(());
        }

        // Tag still-running sessions as interrupted by daemon shutdown BEFORE signalling them
        // so explicitly preserved sessions are eligible for recovery after restart (F39).
        let shutdown_ms = current_unix_ms();
        for entry in &active {
            let mark_interrupted = {
                let mut st = entry.state.lock().expect("session state mutex poisoned");
                if !st.manual_terminated {
                    st.interrupted_by_daemon = true;
                    true
                } else {
                    false
                }
            };
            if mark_interrupted && let Some(ref rstore) = self.recovery_store {
                let _ = rstore.update_live(&entry.id, |rec| {
                    if !rec.manual_terminated {
                        rec.interrupted_by_daemon = true;
                        rec.updated_at_ms = shutdown_ms;
                    }
                });
            }
        }

        if any_exit_persist_failed(&active) {
            return Err(CoreError::ExitNotPersisted);
        }

        if force {
            for entry in &active {
                if !entry.is_exited() || is_process_group_alive(entry.pgid) {
                    send_signal_to_pgid(entry.pgid, libc::SIGKILL);
                }
            }
        } else {
            for entry in &active {
                if !entry.is_exited() || is_process_group_alive(entry.pgid) {
                    send_signal_to_pgid(entry.pgid, libc::SIGTERM);
                }
            }

            let grace_deadline = Instant::now() + Duration::from_millis(SHUTDOWN_GRACEFUL_MS);
            while Instant::now() < grace_deadline {
                if active.iter().all(|entry| entry.is_fully_terminated()) {
                    return Ok(());
                }
                if any_exit_persist_failed(&active) {
                    return Err(CoreError::ExitNotPersisted);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }

            for entry in &active {
                if !entry.is_exited() || is_process_group_alive(entry.pgid) {
                    send_signal_to_pgid(entry.pgid, libc::SIGKILL);
                }
            }
        }

        let kill_deadline = Instant::now() + SIGKILL_REAP_TIMEOUT;
        while Instant::now() < kill_deadline {
            if active.iter().all(|entry| entry.is_fully_terminated()) {
                return Ok(());
            }
            if any_exit_persist_failed(&active) {
                return Err(CoreError::ExitNotPersisted);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        if any_exit_persist_failed(&active) {
            return Err(CoreError::ExitNotPersisted);
        }
        Ok(())
    }

    fn lookup_entry(&self, target: &str) -> Result<Arc<SessionEntry>, JsonRpcError> {
        self.lookup_entry_with_policy(target, TargetLookupPolicy::PreferLive)
    }

    fn lookup_entry_live(&self, target: &str) -> Result<Arc<SessionEntry>, JsonRpcError> {
        self.lookup_entry_with_policy(target, TargetLookupPolicy::LiveOnly)
    }

    fn lookup_entry_with_policy(
        &self,
        target: &str,
        policy: TargetLookupPolicy,
    ) -> Result<Arc<SessionEntry>, JsonRpcError> {
        let guard = self.sessions.lock().expect("sessions mutex poisoned");
        let items: Vec<(SessionId, Option<String>, Option<String>, bool)> = guard
            .values()
            .map(|entry| {
                (
                    entry.id.clone(),
                    entry.address.clone(),
                    entry.name.clone(),
                    entry.is_exited(),
                )
            })
            .collect();
        let id = resolve_target_candidates(
            items
                .iter()
                .map(|(id, address, name, is_exited)| TargetCandidate {
                    id,
                    address: address.as_deref(),
                    name: name.as_deref(),
                    is_exited: *is_exited,
                }),
            target,
            policy,
        )?;
        guard
            .get(&id)
            .cloned()
            .ok_or_else(|| JsonRpcError::session_not_found(target))
    }

    #[cfg(test)]
    pub(crate) fn insert_test_session(
        &self,
        id: &str,
        name: Option<&str>,
        process: ProcessState,
        state: AgentState,
    ) -> SessionId {
        let sid = SessionId::new(id);
        let address = self.allocate_short_address();
        let now_ms = current_unix_ms();
        let already_exited = process.is_exited();
        let entry = Arc::new(SessionEntry {
            id: sid.clone(),
            address: Some(address),
            name: name.map(str::to_owned),
            command: vec!["/bin/true".to_owned()],
            cwd: "/tmp".to_owned(),
            created_at_ms: now_ms,
            created_seq: SESSION_SEQ_COUNTER.fetch_add(1, Ordering::Relaxed),
            pgid: 0,
            osc7577_token: String::new(),
            recovered_from_session_id: None,
            state: Mutex::new(SessionMutableState {
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                process,
                status: AgentStatus {
                    state,
                    app: None,
                    message: None,
                    updated_at_ms: now_ms,
                    attention: None,
                },
                meta: SessionMeta::default(),
                labels: BTreeMap::new(),
                last_output_at: Instant::now(),
                parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                last_cwd: "/tmp".to_owned(),
                preserved: false,
                recovery_command: None,
                recovery_source: None,
                osc7577_hint: None,
                manual_terminated: false,
                interrupted_by_daemon: false,
            }),
            pty: Mutex::new(None),
            screen: Arc::new(Mutex::new(TerminalScreen::new(DEFAULT_COLS, DEFAULT_ROWS))),
            output_tx: broadcast::channel(ATTACH_OUTPUT_CAPACITY).0,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            delivery: Arc::new(DeliveryState::new()),
            exit_persisted: Arc::new(AtomicBool::new(already_exited)),
            exit_persist_failed: AtomicBool::new(false),
            exit_notify: Arc::new(Notify::new()),
        });
        self.sessions
            .lock()
            .expect("sessions lock")
            .insert(sid.clone(), entry);
        sid
    }

    #[cfg(test)]
    pub(crate) fn push_test_output(&self, target: &str, bytes: &[u8]) {
        let entry = self.lookup_entry(target).expect("lookup test session");
        entry.process_output_chunk(bytes);
    }

    #[cfg(test)]
    pub(crate) fn mark_test_session_exited(&self, target: &str, exit_code: i32) {
        let entry = self.lookup_entry(target).expect("lookup test session");
        let exited_at_ms = current_unix_ms();
        {
            let mut st = entry.state.lock().expect("state lock");
            st.process = ProcessState::Exited {
                exit_code: Some(exit_code),
                signal: None,
                exited_at_ms,
            };
        }
        self.emit_event(DaemonEvent::SessionExited {
            session_id: entry.id.clone(),
            name: entry.name.clone(),
            exit_code: Some(exit_code),
            signal: None,
            timestamp_ms: exited_at_ms,
        });
        entry.exit_persisted.store(true, Ordering::Release);
        entry
            .delivery
            .cancel_all("session exited before delivery could be sent");
    }
}

struct SupervisionRegistryGuard {
    supervisions: Arc<Mutex<HashMap<String, ActiveSupervision>>>,
    supervision_id: String,
}

impl Drop for SupervisionRegistryGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.supervisions.lock() {
            guard.remove(&self.supervision_id);
        }
    }
}

struct OutputWatchersGuard {
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for OutputWatchersGuard {
    fn drop(&mut self) {
        for handle in &self.handles {
            handle.abort();
        }
    }
}

fn snapshot_supervise_children(
    entries: &[Arc<SessionEntry>],
    conditions: &[WaitCondition],
) -> Vec<ChildJobStatus> {
    entries
        .iter()
        .map(|entry| {
            let info = entry.snapshot_info();
            let last_line = {
                let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
                let (content, _, _) = screen.read_plain(Some(8));
                extract_last_non_empty_line(&content)
            };
            classify_child_status(&info, conditions, last_line)
        })
        .collect()
}

fn scan_supervise_output_match(
    entries: &[Arc<SessionEntry>],
    compiled: &CompiledOutputCondition,
) -> Option<OutputMatchResult> {
    for entry in entries {
        let content = {
            let mut screen = entry.screen.lock().expect("session screen mutex poisoned");
            if compiled.is_raw() {
                screen.read_raw(None).0
            } else {
                screen.read_plain(None).0
            }
        };
        if let Some(matched_line) = compiled.find_match(&content) {
            return Some(OutputMatchResult {
                session_id: entry.id.clone(),
                address: entry.address.clone(),
                name: entry.name.clone(),
                pattern: compiled.pattern().to_owned(),
                regex: compiled.is_regex(),
                matched_line,
            });
        }
    }
    None
}

async fn interrupt_supervise_entries(
    entries: &[Arc<SessionEntry>],
    grace_ms: u64,
    force: bool,
) -> InterruptReport {
    let mut results = Vec::with_capacity(entries.len());
    for entry in entries {
        let already_dead = entry.is_exited() && !is_process_group_alive(entry.pgid);
        if already_dead {
            let info = entry.snapshot_info();
            let (exit_code, signal) = extract_process_exit(&info.process);
            results.push(ChildInterruptResult {
                session_id: entry.id.clone(),
                address: entry.address.clone(),
                name: entry.name.clone(),
                action: InterruptAction::AlreadyExited,
                verified_terminated: true,
                process_group_alive: false,
                exit_code,
                signal,
                error: None,
            });
            continue;
        }

        let escalated = terminate_entry(entry, grace_ms, force).await;
        let pg_alive = is_process_group_alive(entry.pgid);
        let info = entry.snapshot_info();
        let (exit_code, signal) = extract_process_exit(&info.process);
        let verified_terminated = info.process.is_exited() && !pg_alive;
        let action = if !verified_terminated {
            InterruptAction::Failed
        } else if force || escalated {
            InterruptAction::EscalatedSigkill
        } else {
            InterruptAction::SignalledSigterm
        };
        let error = (!verified_terminated).then(|| {
            if pg_alive {
                format!("process group {} still alive after termination", entry.pgid)
            } else {
                "child exit was not observed within reap timeout".to_owned()
            }
        });
        results.push(ChildInterruptResult {
            session_id: entry.id.clone(),
            address: entry.address.clone(),
            name: entry.name.clone(),
            action,
            verified_terminated,
            process_group_alive: pg_alive,
            exit_code,
            signal,
            error,
        });
    }
    summarize_interrupt_report(true, results)
}

struct QueuedDeliveryCancelGuard {
    delivery: Arc<DeliveryState>,
    delivery_id: String,
    armed: bool,
}

impl Drop for QueuedDeliveryCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            let removed = {
                let mut inner = self
                    .delivery
                    .inner
                    .lock()
                    .expect("delivery state mutex poisoned");
                inner.remove_by_id(&self.delivery_id).is_some()
            };
            if removed {
                self.delivery.wake();
            }
        }
    }
}

fn write_entry_pty_bytes(
    entry: &SessionEntry,
    payload: &[u8],
    target_label: &str,
) -> Result<usize, JsonRpcError> {
    let mut pty_guard = entry.pty.lock().expect("session pty mutex poisoned");
    let Some(pty) = pty_guard.as_mut() else {
        return Err(JsonRpcError::session_already_exited(target_label));
    };
    pty.writer.write_all(payload).map_err(|err| {
        if entry.is_exited() {
            JsonRpcError::session_already_exited(target_label)
        } else {
            JsonRpcError::internal_error(format!("failed to write to PTY stdin: {err}"))
        }
    })?;
    pty.writer.flush().map_err(|err| {
        if entry.is_exited() {
            JsonRpcError::session_already_exited(target_label)
        } else {
            JsonRpcError::internal_error(format!("failed to flush PTY stdin: {err}"))
        }
    })?;
    Ok(payload.len())
}

fn spawn_delivery_flusher(entry: Arc<SessionEntry>) {
    tokio::spawn(async move {
        loop {
            // Register notification BEFORE locking `delivery.inner` to avoid missed wakeups.
            let notified = entry.delivery.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let next_wait: Option<DraftWait> = {
                let mut inner = entry
                    .delivery
                    .inner
                    .lock()
                    .expect("delivery state mutex poisoned");

                loop {
                    if inner.queue.is_empty() {
                        inner.flusher_running = false;
                        return;
                    }

                    // Strict lock order: delivery.inner -> entry.state.
                    let (is_exited, is_blocked) = {
                        let st = entry.state.lock().expect("session state mutex poisoned");
                        (
                            st.process.is_exited(),
                            st.status.state == AgentState::Blocked,
                        )
                    };

                    if is_exited {
                        let drained: Vec<QueuedDelivery> = inner.queue.drain(..).collect();
                        inner.flusher_running = false;
                        drop(inner);
                        for item in drained {
                            if let Some(tx) = item.responder {
                                let _ = tx.send(DeliveryResolution {
                                    status: DeliveryStatus::Cancelled,
                                    bytes_written: 0,
                                    waited_ms: item.enqueued_at.elapsed().as_millis() as u64,
                                    queued_depth: 0,
                                    reason: Some(
                                        "session exited before delivery could be sent".to_owned(),
                                    ),
                                });
                            }
                        }
                        return;
                    }

                    let front_allow_blocked = inner
                        .queue
                        .front()
                        .expect("queue checked non-empty")
                        .allow_while_blocked;
                    if is_blocked && !front_allow_blocked {
                        let item = inner.queue.pop_front().expect("queue checked non-empty");
                        let remaining_depth = inner.queue.len();
                        if let Some(tx) = item.responder {
                            let _ = tx.send(DeliveryResolution {
                                status: DeliveryStatus::BlockedRefused,
                                bytes_written: 0,
                                waited_ms: item.enqueued_at.elapsed().as_millis() as u64,
                                queued_depth: remaining_depth,
                                reason: Some(BLOCKED_REFUSED_REASON.to_owned()),
                            });
                        }
                        continue;
                    }

                    let now = Instant::now();
                    let front_quiet = inner
                        .queue
                        .front()
                        .expect("queue checked non-empty")
                        .quiet_window;
                    match draft_remaining_wait(&inner.draft, now, front_quiet) {
                        DraftWait::Ready => {
                            let item = inner.queue.pop_front().expect("queue checked non-empty");
                            let write_res =
                                write_entry_pty_bytes(&entry, &item.payload, entry.id.as_str());
                            let remaining_depth = inner.queue.len();
                            match write_res {
                                Ok(bytes_written) => {
                                    if let Some(key) = item.idempotency_key {
                                        inner.delivered_keys.insert(key);
                                    }
                                    if let Some(tx) = item.responder {
                                        let _ = tx.send(DeliveryResolution {
                                            status: DeliveryStatus::Sent,
                                            bytes_written,
                                            waited_ms: item.enqueued_at.elapsed().as_millis()
                                                as u64,
                                            queued_depth: remaining_depth,
                                            reason: None,
                                        });
                                    }
                                }
                                Err(err) => {
                                    if let Some(tx) = item.responder {
                                        let _ = tx.send(DeliveryResolution {
                                            status: DeliveryStatus::Cancelled,
                                            bytes_written: 0,
                                            waited_ms: item.enqueued_at.elapsed().as_millis()
                                                as u64,
                                            queued_depth: remaining_depth,
                                            reason: Some(err.message),
                                        });
                                    }
                                }
                            }
                        }
                        wait => break Some(wait),
                    }
                }
            };

            match next_wait {
                Some(DraftWait::QuietRemaining(dur)) => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = tokio::time::sleep(dur) => {}
                    }
                }
                Some(DraftWait::InBracketedPaste) => {
                    notified.await;
                }
                Some(DraftWait::Ready) | None => {}
            }
        }
    });
}

/// Evaluates an ordered list of [`WaitCondition`]s against a session's process and agent status,
/// returning the first matching condition.
pub fn match_wait_conditions(
    conditions: &[WaitCondition],
    process: &ProcessState,
    status: &AgentStatus,
) -> Option<WaitCondition> {
    conditions
        .iter()
        .copied()
        .find(|cond| cond.matches(process, status))
}

/// Returns `true` if `event` passes an optional `target_filter` session ID constraint.
pub fn event_matches_filter(event: &DaemonEvent, target_filter: Option<&SessionId>) -> bool {
    match target_filter {
        Some(expected_id) => event.session_id() == expected_id,
        None => true,
    }
}

fn match_agent_state_condition(
    conditions: &[WaitCondition],
    state: AgentState,
) -> Option<WaitCondition> {
    let target = match state {
        AgentState::Idle => WaitCondition::Idle,
        AgentState::Working => WaitCondition::Working,
        AgentState::Blocked => WaitCondition::Blocked,
        AgentState::Done => WaitCondition::Done,
        AgentState::Error => WaitCondition::Error,
    };
    conditions.iter().copied().find(|cond| *cond == target)
}

fn format_wait_conditions(conditions: &[WaitCondition]) -> String {
    conditions
        .iter()
        .map(WaitCondition::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

/// Maximum allowed length (in ASCII bytes) for a session label key.
pub const MAX_LABEL_KEY_LEN: usize = 64;

/// Maximum allowed length (in Unicode scalar values) for a session label value.
pub const MAX_LABEL_VALUE_LEN: usize = 256;

/// Parses a monotonic short terminal address (`t1`, `t2`, ..., case-insensitive `T1`).
///
/// Rejects `t0`, leading zeros (`t01`), non-numeric suffixes, and empty strings.
pub fn parse_short_address(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix('t')
        .or_else(|| trimmed.strip_prefix('T'))?;
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = rest.parse::<u64>().ok()?;
    (num >= 1).then_some(num)
}

/// Formats a positive sequence number into its canonical short terminal address (`"t1"`, `"t2"`, ...).
pub fn format_short_address(n: u64) -> String {
    format!("t{n}")
}

/// Validates a session label key: non-empty, ASCII `[A-Za-z0-9._/-]`, at most 64 characters.
pub fn validate_label_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("label key must not be empty".to_owned());
    }
    if key.len() > MAX_LABEL_KEY_LEN {
        return Err(format!(
            "label key {key:?} exceeds maximum length of {MAX_LABEL_KEY_LEN} characters"
        ));
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(format!(
            "label key {key:?} may only contain ASCII letters, digits, '.', '_', '/', and '-'"
        ));
    }
    Ok(())
}

/// Validates a session label value: at most 256 characters and no control characters.
pub fn validate_label_value(value: &str) -> Result<(), String> {
    if value.chars().count() > MAX_LABEL_VALUE_LEN {
        return Err(format!(
            "label value exceeds maximum length of {MAX_LABEL_VALUE_LEN} characters"
        ));
    }
    if value.chars().any(|c| c.is_control() || c == '\0') {
        return Err("label value must not contain control characters".to_owned());
    }
    Ok(())
}

/// Validates all key/value entries in a label map, returning `INVALID_PARAMS` on failure.
pub fn validate_labels(labels: &BTreeMap<String, String>) -> Result<(), JsonRpcError> {
    for (k, v) in labels {
        if let Err(reason) = validate_label_key(k) {
            return Err(JsonRpcError::invalid_params(reason));
        }
        if let Err(reason) = validate_label_value(v) {
            return Err(JsonRpcError::invalid_params(format!(
                "invalid value for label {k:?}: {reason}"
            )));
        }
    }
    Ok(())
}

/// Parses a `KEY=VALUE` label argument and validates both key and value.
pub fn parse_label_kv(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(format!("invalid label {raw:?}; expected KEY=VALUE"));
    };
    validate_label_key(key)?;
    validate_label_value(value)?;
    Ok((key.to_owned(), value.to_owned()))
}

/// Filter predicate parsed from `--label KEY=VALUE` or `--label KEY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelFilter {
    /// Matches any session that has `key` present regardless of its value.
    Exists(String),
    /// Matches any session whose label `key` equals `value`.
    Equals(String, String),
}

/// Parses a label filter (`KEY=VALUE` for exact match, or `KEY` for existence check).
pub fn parse_label_filter(raw: &str) -> Result<LabelFilter, String> {
    if let Some((key, value)) = raw.split_once('=') {
        validate_label_key(key)?;
        validate_label_value(value)?;
        Ok(LabelFilter::Equals(key.to_owned(), value.to_owned()))
    } else {
        validate_label_key(raw)?;
        Ok(LabelFilter::Exists(raw.to_owned()))
    }
}

/// Returns `true` when `labels` satisfies every filter in `filters` (logical AND).
pub fn labels_match_filters(labels: &BTreeMap<String, String>, filters: &[LabelFilter]) -> bool {
    filters.iter().all(|filter| match filter {
        LabelFilter::Exists(key) => labels.contains_key(key),
        LabelFilter::Equals(key, expected) => labels.get(key).is_some_and(|v| v == expected),
    })
}

/// Policy controlling how exited sessions are handled during target resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetLookupPolicy {
    /// Match any session in the registry; if a name collides across live and exited, prefer live.
    Any,
    /// Prefer live sessions when a name matches both live and exited, falling back to exited when
    /// only an exited session matches (used for read/get/wait/remove/attach/label).
    PreferLive,
    /// Strictly require a live session (`send`, `quick_reply`, `resize`, `kill`): prefer live when
    /// both live and exited share a name, and return `SESSION_ALREADY_EXITED` (`-32003`) if only
    /// an exited session matches.
    LiveOnly,
    /// Offline persisted history lookup (`wells logs`, `wells resume`): caller orders records
    /// newest-first so reused historical names resolve to the newest record.
    HistoryNewest,
}

/// Candidate session descriptor supplied to [`resolve_target_candidates`].
#[derive(Debug, Clone, Copy)]
pub struct TargetCandidate<'a> {
    /// Unique session identifier.
    pub id: &'a SessionId,
    /// Monotonic short terminal address (e.g., `"t1"`).
    pub address: Option<&'a str>,
    /// Optional human-readable session name.
    pub name: Option<&'a str>,
    /// Whether this session has already exited.
    pub is_exited: bool,
}

fn sorted_candidate_ids(candidates: &[TargetCandidate<'_>]) -> Vec<String> {
    let mut ids: Vec<String> = candidates.iter().map(|c| c.id.0.clone()).collect();
    ids.sort();
    ids
}

/// Strict target resolver shared across live daemon RPCs, CLI, GUI, and persisted history:
/// 1. Optional `local:` prefix is stripped (rejecting empty remainder with `INVALID_PARAMS`).
/// 2. Exact short address match (`t1` / case-insensitive `T1`).
/// 3. Exact `name` match (live preferred over exited for live/prefer-live policies; newest wins
///    for `HistoryNewest`).
/// 4. Exact `id` match.
/// 5. Unique `id` prefix match across all candidates (`AMBIGUOUS_TARGET` on >1 match; never
///    guesses or auto-selects).
///
/// Under [`TargetLookupPolicy::LiveOnly`], matching an exited session returns
/// [`wells_protocol::error_code::SESSION_ALREADY_EXITED`] (`-32003`).
pub fn resolve_target_candidates<'a>(
    candidates: impl IntoIterator<Item = TargetCandidate<'a>>,
    raw_target: &str,
    policy: TargetLookupPolicy,
) -> Result<SessionId, JsonRpcError> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(JsonRpcError::session_not_found(raw_target));
    }

    let target = if let Some((prefix, rest)) = trimmed.split_once(':')
        && prefix.trim().eq_ignore_ascii_case("local")
    {
        let rest_trimmed = rest.trim();
        if rest_trimmed.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session target after 'local:' must not be empty",
            ));
        }
        rest_trimmed
    } else {
        trimmed
    };

    let items: Vec<TargetCandidate<'a>> = candidates.into_iter().collect();

    // 1. Exact short address match (case-insensitive, e.g. `t1` or `T1`)
    let addr_matches: Vec<TargetCandidate<'a>> = items
        .iter()
        .copied()
        .filter(|c| {
            c.address
                .is_some_and(|addr| addr.eq_ignore_ascii_case(target))
        })
        .collect();
    if !addr_matches.is_empty() {
        if addr_matches.len() > 1 {
            return Err(JsonRpcError::ambiguous_target(
                raw_target,
                sorted_candidate_ids(&addr_matches),
            ));
        }
        let matched = addr_matches[0];
        if policy == TargetLookupPolicy::LiveOnly && matched.is_exited {
            return Err(JsonRpcError::session_already_exited(raw_target));
        }
        return Ok(matched.id.clone());
    }

    // 2. Exact name match
    let name_matches: Vec<TargetCandidate<'a>> = items
        .iter()
        .copied()
        .filter(|c| c.name == Some(target))
        .collect();
    if !name_matches.is_empty() {
        if policy == TargetLookupPolicy::HistoryNewest {
            return Ok(name_matches[0].id.clone());
        }
        let live_matches: Vec<TargetCandidate<'a>> = name_matches
            .iter()
            .copied()
            .filter(|c| !c.is_exited)
            .collect();
        match live_matches.len() {
            1 => return Ok(live_matches[0].id.clone()),
            n if n > 1 => {
                return Err(JsonRpcError::ambiguous_target(
                    raw_target,
                    sorted_candidate_ids(&live_matches),
                ));
            }
            _ => {
                if policy == TargetLookupPolicy::LiveOnly {
                    return Err(JsonRpcError::session_already_exited(raw_target));
                }
                if name_matches.len() == 1 {
                    return Ok(name_matches[0].id.clone());
                }
                return Err(JsonRpcError::ambiguous_target(
                    raw_target,
                    sorted_candidate_ids(&name_matches),
                ));
            }
        }
    }

    // 3. Exact ID match
    let id_matches: Vec<TargetCandidate<'a>> = items
        .iter()
        .copied()
        .filter(|c| c.id.as_str() == target)
        .collect();
    if !id_matches.is_empty() {
        if id_matches.len() > 1 {
            return Err(JsonRpcError::ambiguous_target(
                raw_target,
                sorted_candidate_ids(&id_matches),
            ));
        }
        let matched = id_matches[0];
        if policy == TargetLookupPolicy::LiveOnly && matched.is_exited {
            return Err(JsonRpcError::session_already_exited(raw_target));
        }
        return Ok(matched.id.clone());
    }

    // 4. Unique ID prefix match (never guesses when multiple candidates share a prefix)
    let prefix_matches: Vec<TargetCandidate<'a>> = items
        .iter()
        .copied()
        .filter(|c| c.id.as_str().starts_with(target))
        .collect();
    match prefix_matches.len() {
        0 => Err(JsonRpcError::session_not_found(raw_target)),
        1 => {
            let matched = prefix_matches[0];
            if policy == TargetLookupPolicy::LiveOnly && matched.is_exited {
                Err(JsonRpcError::session_already_exited(raw_target))
            } else {
                Ok(matched.id.clone())
            }
        }
        _ => Err(JsonRpcError::ambiguous_target(
            raw_target,
            sorted_candidate_ids(&prefix_matches),
        )),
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
    resolve_target_candidates(
        sessions.into_iter().map(|(id, name)| TargetCandidate {
            id,
            address: None,
            name,
            is_exited: false,
        }),
        target,
        TargetLookupPolicy::HistoryNewest,
    )
}

fn normalize_opt_string(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn validate_adoptable(
    process: &ProcessState,
    meta: &SessionMeta,
    stable_id: &str,
) -> Result<(), JsonRpcError> {
    if !process.is_running() {
        return Err(JsonRpcError::session_already_exited(stable_id));
    }
    if meta.team_id.is_some() {
        return Err(JsonRpcError::invalid_state(
            "session already belongs to a team",
        ));
    }
    Ok(())
}

fn apply_adoption_meta(
    meta: &mut SessionMeta,
    team_id: &str,
    team_name: &str,
    existing_lead: Option<SessionId>,
    created: bool,
) {
    meta.team_id = Some(team_id.to_owned());
    meta.team_name = Some(team_name.to_owned());
    meta.role = if created {
        TeamRole::Lead
    } else {
        TeamRole::Worker
    };
    meta.parent_session_id = if created { None } else { existing_lead };
}

fn any_exit_persist_failed(entries: &[Arc<SessionEntry>]) -> bool {
    entries.iter().any(|entry| {
        entry.exit_persist_failed.load(Ordering::Acquire) && !entry.is_fully_terminated()
    })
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
    fn adoption_validation_accepts_only_running_standalone_sessions() {
        let running = ProcessState::Running { pid: 123 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 1,
        };
        assert!(validate_adoptable(&running, &SessionMeta::default(), "stable-id").is_ok());
        assert_eq!(
            validate_adoptable(&exited, &SessionMeta::default(), "stable-id")
                .unwrap_err()
                .code,
            error_code::SESSION_ALREADY_EXITED
        );
        assert_eq!(
            validate_adoptable(
                &running,
                &SessionMeta {
                    team_id: Some("existing".into()),
                    ..Default::default()
                },
                "stable-id",
            )
            .unwrap_err()
            .code,
            error_code::INVALID_STATE
        );
    }

    #[test]
    fn adoption_metadata_makes_new_team_lead_and_preserves_existing_lead() {
        let lead = SessionId::new("old-lead");
        let mut existing_meta = SessionMeta::default();
        apply_adoption_meta(
            &mut existing_meta,
            "alpha-id",
            "Alpha",
            Some(lead.clone()),
            false,
        );
        assert_eq!(existing_meta.team_id.as_deref(), Some("alpha-id"));
        assert_eq!(existing_meta.role, TeamRole::Worker);
        assert_eq!(existing_meta.parent_session_id, Some(lead));

        let mut new_meta = SessionMeta::default();
        apply_adoption_meta(&mut new_meta, "fresh-id", "Fresh", None, true);
        assert_eq!(new_meta.role, TeamRole::Lead);
        assert!(new_meta.parent_session_id.is_none());
    }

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
            address: Some("t1".to_owned()),
            name: Some("worker".to_owned()),
            command: vec!["/bin/true".to_owned()],
            cwd: "/tmp".to_owned(),
            created_at_ms: now_ms,
            created_seq: 1,
            pgid: 0,
            osc7577_token: String::new(),
            recovered_from_session_id: None,
            state: Mutex::new(SessionMutableState {
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                process: ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: now_ms,
                },
                status: AgentStatus::default(),
                meta: SessionMeta::default(),
                labels: BTreeMap::new(),
                last_output_at: Instant::now(),
                parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                last_cwd: "/tmp".to_owned(),
                preserved: false,
                recovery_command: None,
                recovery_source: None,
                osc7577_hint: None,
                manual_terminated: false,
                interrupted_by_daemon: false,
            }),
            pty: Mutex::new(None),
            screen: Arc::new(Mutex::new(TerminalScreen::new(DEFAULT_COLS, DEFAULT_ROWS))),
            output_tx: broadcast::channel(ATTACH_OUTPUT_CAPACITY).0,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            delivery: Arc::new(DeliveryState::new()),
            exit_persisted: Arc::new(AtomicBool::new(true)),
            exit_persist_failed: AtomicBool::new(false),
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
    fn send_and_resize_reject_invalid_params_and_exited_sessions() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-send.sock"));
        let existing_id = SessionId::new("aabbccdd");
        let now_ms = current_unix_ms();
        let entry = Arc::new(SessionEntry {
            id: existing_id.clone(),
            address: Some("t1".to_owned()),
            name: Some("done-worker".to_owned()),
            command: vec!["/bin/true".to_owned()],
            cwd: "/tmp".to_owned(),
            created_at_ms: now_ms,
            created_seq: 1,
            pgid: 0,
            osc7577_token: String::new(),
            recovered_from_session_id: None,
            state: Mutex::new(SessionMutableState {
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                process: ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: now_ms,
                },
                status: AgentStatus::default(),
                meta: SessionMeta::default(),
                labels: BTreeMap::new(),
                last_output_at: Instant::now(),
                parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                last_cwd: "/tmp".to_owned(),
                preserved: false,
                recovery_command: None,
                recovery_source: None,
                osc7577_hint: None,
                manual_terminated: false,
                interrupted_by_daemon: false,
            }),
            pty: Mutex::new(None),
            screen: Arc::new(Mutex::new(TerminalScreen::new(DEFAULT_COLS, DEFAULT_ROWS))),
            output_tx: broadcast::channel(ATTACH_OUTPUT_CAPACITY).0,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            delivery: Arc::new(DeliveryState::new()),
            exit_persisted: Arc::new(AtomicBool::new(true)),
            exit_persist_failed: AtomicBool::new(false),
            exit_notify: Arc::new(Notify::new()),
        });
        mgr.sessions
            .lock()
            .expect("lock")
            .insert(existing_id, entry);

        // Sending neither text nor keys -> INVALID_PARAMS (-32602)
        let empty_send = mgr
            .send(SessionSendParams {
                target: "done-worker".to_owned(),
                text: None,
                no_enter: false,
                keys: vec![],
            })
            .expect_err("empty send must fail");
        assert_eq!(empty_send.code, error_code::INVALID_PARAMS);

        // Sending unknown key -> INVALID_PARAMS (-32602)
        let bad_key = mgr
            .send(SessionSendParams {
                target: "done-worker".to_owned(),
                text: None,
                no_enter: false,
                keys: vec!["not-a-key".to_owned()],
            })
            .expect_err("unknown key must fail");
        assert_eq!(bad_key.code, error_code::INVALID_PARAMS);

        // Sending to exited session -> SESSION_ALREADY_EXITED (-32003)
        let exited_send = mgr
            .send(SessionSendParams {
                target: "done-worker".to_owned(),
                text: Some("hello".to_owned()),
                no_enter: false,
                keys: vec![],
            })
            .expect_err("send to exited session must fail");
        assert_eq!(exited_send.code, error_code::SESSION_ALREADY_EXITED);

        // Resizing to zero dimensions -> INVALID_PARAMS (-32602)
        let bad_resize = mgr
            .resize(SessionResizeParams {
                target: "done-worker".to_owned(),
                cols: 0,
                rows: 24,
            })
            .expect_err("zero cols resize must fail");
        assert_eq!(bad_resize.code, error_code::INVALID_PARAMS);

        // Resizing exited session -> SESSION_ALREADY_EXITED (-32003)
        let exited_resize = mgr
            .resize(SessionResizeParams {
                target: "done-worker".to_owned(),
                cols: 100,
                rows: 30,
            })
            .expect_err("resize exited session must fail");
        assert_eq!(exited_resize.code, error_code::SESSION_ALREADY_EXITED);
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
    fn report_updates_status_preserves_app_and_clears_stale_message() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-report.sock"));
        let now_ms = current_unix_ms();

        let id1 = SessionId::new("ab120001");
        let id2 = SessionId::new("ab129999");

        for (id, name, seq) in [
            (id1.clone(), Some("agent-1".to_owned()), 1),
            (id2.clone(), Some("agent-2".to_owned()), 2),
        ] {
            let entry = Arc::new(SessionEntry {
                id: id.clone(),
                address: Some(format!("t{seq}")),
                name,
                command: vec!["/bin/true".to_owned()],
                cwd: "/tmp".to_owned(),
                created_at_ms: now_ms,
                created_seq: seq,
                pgid: 0,
                osc7577_token: String::new(),
                recovered_from_session_id: None,
                state: Mutex::new(SessionMutableState {
                    cols: DEFAULT_COLS,
                    rows: DEFAULT_ROWS,
                    process: ProcessState::Running {
                        pid: 1000 + seq as u32,
                    },
                    status: AgentStatus {
                        state: AgentState::Idle,
                        app: None,
                        message: None,
                        updated_at_ms: 0,
                        attention: None,
                    },
                    meta: SessionMeta::default(),
                    labels: BTreeMap::new(),
                    last_output_at: Instant::now(),
                    parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                    parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                    last_cwd: "/tmp".to_owned(),
                    preserved: false,
                    recovery_command: None,
                    recovery_source: None,
                    osc7577_hint: None,
                    manual_terminated: false,
                    interrupted_by_daemon: false,
                }),
                pty: Mutex::new(None),
                screen: Arc::new(Mutex::new(TerminalScreen::new(DEFAULT_COLS, DEFAULT_ROWS))),
                output_tx: broadcast::channel(ATTACH_OUTPUT_CAPACITY).0,
                attached_clients: Arc::new(AtomicUsize::new(0)),
                delivery: Arc::new(DeliveryState::new()),
                exit_persisted: Arc::new(AtomicBool::new(false)),
                exit_persist_failed: AtomicBool::new(false),
                exit_notify: Arc::new(Notify::new()),
            });
            mgr.sessions.lock().expect("lock").insert(id, entry);
        }

        // First report sets state, app, and message.
        let r1 = mgr
            .report(SessionReportParams {
                target: "agent-1".to_owned(),
                state: AgentState::Blocked,
                app: Some("claude".to_owned()),
                message: Some("Approve command?".to_owned()),
                ..Default::default()
            })
            .expect("first report");
        assert_eq!(r1.session_id, id1);
        assert_eq!(r1.status.state, AgentState::Blocked);
        assert_eq!(r1.status.app.as_deref(), Some("claude"));
        assert_eq!(r1.status.message.as_deref(), Some("Approve command?"));
        assert!(r1.status.updated_at_ms > 0);

        // Second report with app=None & message=None preserves app="claude" and clears stale message.
        let r2 = mgr
            .report(SessionReportParams {
                target: "ab120".to_owned(), // unique prefix
                state: AgentState::Done,
                app: None,
                message: None,
                ..Default::default()
            })
            .expect("second report via unique prefix");
        assert_eq!(r2.session_id, id1);
        assert_eq!(r2.status.state, AgentState::Done);
        assert_eq!(r2.status.app.as_deref(), Some("claude"));
        assert_eq!(r2.status.message, None);
        assert!(r2.status.updated_at_ms >= r1.status.updated_at_ms);

        // Third report with explicit app replaces existing app.
        let r3 = mgr
            .report(SessionReportParams {
                target: id1.as_str().to_owned(),
                state: AgentState::Error,
                app: Some("codex".to_owned()),
                message: Some("boom".to_owned()),
                ..Default::default()
            })
            .expect("third report via exact id");
        assert_eq!(r3.status.state, AgentState::Error);
        assert_eq!(r3.status.app.as_deref(), Some("codex"));
        assert_eq!(r3.status.message.as_deref(), Some("boom"));

        // Verify persisted via session.get.
        let fetched = mgr.get("agent-1").expect("session.get");
        assert_eq!(fetched.session.status, r3.status);

        // Unknown target -> SESSION_NOT_FOUND (-32001)
        let missing = mgr
            .report(SessionReportParams {
                target: "nonexistent".to_owned(),
                state: AgentState::Working,
                app: None,
                message: None,
                ..Default::default()
            })
            .expect_err("missing target must error");
        assert_eq!(missing.code, error_code::SESSION_NOT_FOUND);

        // Ambiguous prefix -> AMBIGUOUS_TARGET (-32006)
        let ambig = mgr
            .report(SessionReportParams {
                target: "ab12".to_owned(),
                state: AgentState::Working,
                app: None,
                message: None,
                ..Default::default()
            })
            .expect_err("ambiguous prefix must error");
        assert_eq!(ambig.code, error_code::AMBIGUOUS_TARGET);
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

    fn insert_synthetic_session(
        mgr: &SessionManager,
        id: &str,
        name: Option<&str>,
        process: ProcessState,
        state: AgentState,
    ) -> SessionId {
        let sid = SessionId::new(id);
        let now_ms = current_unix_ms();
        let already_exited = process.is_exited();
        let entry = Arc::new(SessionEntry {
            id: sid.clone(),
            address: Some(mgr.allocate_short_address()),
            name: name.map(str::to_owned),
            command: vec!["/bin/true".to_owned()],
            cwd: "/tmp".to_owned(),
            created_at_ms: now_ms,
            created_seq: SESSION_SEQ_COUNTER.fetch_add(1, Ordering::Relaxed),
            pgid: 0,
            osc7577_token: String::new(),
            recovered_from_session_id: None,
            state: Mutex::new(SessionMutableState {
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                process,
                status: AgentStatus {
                    state,
                    app: None,
                    message: None,
                    updated_at_ms: now_ms,
                    attention: None,
                },
                meta: SessionMeta::default(),
                labels: BTreeMap::new(),
                last_output_at: Instant::now(),
                parent_notify_enabled: DEFAULT_PARENT_NOTIFY_ENABLED,
                parent_notify_quiet_ms: DEFAULT_DELIVERY_QUIET_MS,
                last_cwd: "/tmp".to_owned(),
                preserved: false,
                recovery_command: None,
                recovery_source: None,
                osc7577_hint: None,
                manual_terminated: false,
                interrupted_by_daemon: false,
            }),
            pty: Mutex::new(None),
            screen: Arc::new(Mutex::new(TerminalScreen::new(DEFAULT_COLS, DEFAULT_ROWS))),
            output_tx: broadcast::channel(ATTACH_OUTPUT_CAPACITY).0,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            delivery: Arc::new(DeliveryState::new()),
            exit_persisted: Arc::new(AtomicBool::new(already_exited)),
            exit_persist_failed: AtomicBool::new(false),
            exit_notify: Arc::new(Notify::new()),
        });
        mgr.sessions
            .lock()
            .expect("sessions lock")
            .insert(sid.clone(), entry);
        sid
    }

    #[test]
    fn wait_condition_matcher_covers_all_agent_states_and_exited() {
        let running = ProcessState::Running { pid: 100 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 999,
        };

        let all_states = [
            (AgentState::Idle, WaitCondition::Idle),
            (AgentState::Working, WaitCondition::Working),
            (AgentState::Blocked, WaitCondition::Blocked),
            (AgentState::Done, WaitCondition::Done),
            (AgentState::Error, WaitCondition::Error),
        ];

        for (agent_state, expected_cond) in all_states {
            let status = AgentStatus {
                state: agent_state,
                app: None,
                message: None,
                updated_at_ms: 100,
                attention: None,
            };
            assert_eq!(
                match_wait_conditions(&[expected_cond], &running, &status),
                Some(expected_cond)
            );
            assert_eq!(
                match_wait_conditions(&[WaitCondition::Exited], &running, &status),
                None
            );
            // Once exited, non-Exited conditions do not match, while Exited matches.
            assert_eq!(
                match_wait_conditions(&[expected_cond], &exited, &status),
                None
            );
            assert_eq!(
                match_wait_conditions(&[expected_cond, WaitCondition::Exited], &exited, &status),
                Some(WaitCondition::Exited)
            );
        }

        // Default conditions match Blocked, Done, Error, Exited, and do not match Idle or Working.
        for (state, should_match) in [
            (AgentState::Idle, None),
            (AgentState::Working, None),
            (AgentState::Blocked, Some(WaitCondition::Blocked)),
            (AgentState::Done, Some(WaitCondition::Done)),
            (AgentState::Error, Some(WaitCondition::Error)),
        ] {
            let status = AgentStatus {
                state,
                app: None,
                message: None,
                updated_at_ms: 100,
                attention: None,
            };
            assert_eq!(
                match_wait_conditions(&DEFAULT_WAIT_CONDITIONS, &running, &status),
                should_match
            );
        }
    }

    #[test]
    fn event_filter_matches_all_or_specific_session_id() {
        let sid_a = SessionId::new("aaaa0001");
        let sid_b = SessionId::new("bbbb0002");
        let ev = DaemonEvent::SessionRemoved {
            session_id: sid_a.clone(),
            name: Some("worker-a".to_owned()),
            timestamp_ms: 123,
        };
        assert!(event_matches_filter(&ev, None));
        assert!(event_matches_filter(&ev, Some(&sid_a)));
        assert!(!event_matches_filter(&ev, Some(&sid_b)));
    }

    #[tokio::test]
    async fn wait_returns_immediately_when_session_already_matches() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-wait-imm.sock"));
        let blocked_id = insert_synthetic_session(
            &mgr,
            "aa000001",
            Some("blocked-worker"),
            ProcessState::Running { pid: 1001 },
            AgentState::Blocked,
        );
        let exited_id = insert_synthetic_session(
            &mgr,
            "aa000002",
            Some("exited-worker"),
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 500,
            },
            AgentState::Working,
        );

        // Empty states uses DEFAULT_WAIT_CONDITIONS and matches Blocked immediately.
        let res = mgr
            .wait(SessionWaitParams {
                target: "blocked-worker".to_owned(),
                states: vec![],
                timeout_ms: Some(1_000),
            })
            .await
            .expect("already blocked should return immediately");
        assert_eq!(res.session.id, blocked_id);
        assert_eq!(res.matched, WaitCondition::Blocked);

        // Empty states also matches Exited immediately.
        let res_exited = mgr
            .wait(SessionWaitParams {
                target: "exited-worker".to_owned(),
                states: vec![],
                timeout_ms: Some(1_000),
            })
            .await
            .expect("already exited should return immediately");
        assert_eq!(res_exited.session.id, exited_id);
        assert_eq!(res_exited.matched, WaitCondition::Exited);
    }

    #[tokio::test]
    async fn wait_unblocks_immediately_when_report_transitions_state() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from(
            "/tmp/wells-unit-wait-report.sock",
        )));
        let sid = insert_synthetic_session(
            &mgr,
            "bb000001",
            Some("worker"),
            ProcessState::Running { pid: 2001 },
            AgentState::Working,
        );

        let mut events_rx = mgr.subscribe_events();

        let waiter_mgr = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move {
            waiter_mgr
                .wait(SessionWaitParams {
                    target: "worker".to_owned(),
                    states: vec![WaitCondition::Blocked, WaitCondition::Done],
                    timeout_ms: Some(2_000),
                })
                .await
        });

        // Yield once so waiter enters its `rx.recv().await` loop.
        tokio::task::yield_now().await;

        mgr.report(SessionReportParams {
            target: "worker".to_owned(),
            state: AgentState::Blocked,
            app: Some("claude".to_owned()),
            message: Some("Approve?".to_owned()),
            ..Default::default()
        })
        .expect("report blocked");

        let res = waiter
            .await
            .expect("waiter task join")
            .expect("wait must unblock on blocked");
        assert_eq!(res.session.id, sid);
        assert_eq!(res.matched, WaitCondition::Blocked);
        assert_eq!(res.session.status.state, AgentState::Blocked);
        assert_eq!(res.session.status.app.as_deref(), Some("claude"));
        assert_eq!(res.session.status.message.as_deref(), Some("Approve?"));

        // Verify the broadcast event carried both previous (Working) and current (Blocked).
        match events_rx.recv().await.expect("status changed event") {
            DaemonEvent::SessionStatusChanged {
                session_id,
                name,
                previous,
                current,
                ..
            } => {
                assert_eq!(session_id, sid);
                assert_eq!(name.as_deref(), Some("worker"));
                assert_eq!(previous.state, AgentState::Working);
                assert_eq!(current.state, AgentState::Blocked);
                assert_eq!(current.app.as_deref(), Some("claude"));
                assert_eq!(current.message.as_deref(), Some("Approve?"));
            }
            other => panic!("expected SessionStatusChanged, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn wait_returns_timeout_error_when_deadline_elapses() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-wait-timeout.sock"));
        let _ = insert_synthetic_session(
            &mgr,
            "cc000001",
            Some("sleeper"),
            ProcessState::Running { pid: 3001 },
            AgentState::Working,
        );

        let err = mgr
            .wait(SessionWaitParams {
                target: "sleeper".to_owned(),
                states: vec![WaitCondition::Blocked],
                timeout_ms: Some(40),
            })
            .await
            .expect_err("wait should time out");
        assert_eq!(err.code, error_code::TIMEOUT);
    }

    #[tokio::test]
    async fn wait_returns_session_not_found_when_removed_while_waiting() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from(
            "/tmp/wells-unit-wait-rm.sock",
        )));
        let _ = insert_synthetic_session(
            &mgr,
            "dd000001",
            Some("ephemeral"),
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 100,
            },
            AgentState::Idle,
        );

        let waiter_mgr = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move {
            // Waiting only for Blocked (not Exited), so it stays blocked until removed.
            waiter_mgr
                .wait(SessionWaitParams {
                    target: "ephemeral".to_owned(),
                    states: vec![WaitCondition::Blocked],
                    timeout_ms: Some(2_000),
                })
                .await
        });

        tokio::task::yield_now().await;

        mgr.remove(SessionRemoveParams {
            target: "ephemeral".to_owned(),
            force: false,
        })
        .await
        .expect("remove exited session");

        let err = waiter
            .await
            .expect("waiter join")
            .expect_err("wait must return session_not_found when removed");
        assert_eq!(err.code, error_code::SESSION_NOT_FOUND);
    }

    #[tokio::test]
    async fn wait_recovers_cleanly_from_lagged_broadcast_receiver() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from(
            "/tmp/wells-unit-wait-lag.sock",
        )));
        let target_id = insert_synthetic_session(
            &mgr,
            "ee000001",
            Some("target"),
            ProcessState::Running { pid: 4001 },
            AgentState::Working,
        );
        let _noise_id = insert_synthetic_session(
            &mgr,
            "ee000002",
            Some("noise"),
            ProcessState::Running { pid: 4002 },
            AgentState::Working,
        );

        let waiter_mgr = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move {
            waiter_mgr
                .wait(SessionWaitParams {
                    target: "target".to_owned(),
                    states: vec![WaitCondition::Done],
                    timeout_ms: Some(2_000),
                })
                .await
        });

        tokio::task::yield_now().await;

        // Transition target to Done, then overflow the broadcast ring buffer with > EVENT_BUS_CAPACITY
        // unrelated events so the waiter's receiver encounters `RecvError::Lagged`.
        mgr.report(SessionReportParams {
            target: "target".to_owned(),
            state: AgentState::Done,
            app: None,
            message: Some("finished".to_owned()),
            ..Default::default()
        })
        .expect("report target done");

        for i in 0..(EVENT_BUS_CAPACITY + 64) {
            mgr.emit_event(DaemonEvent::SessionRemoved {
                session_id: SessionId::new("ee000002"),
                name: Some(format!("noise-{i}")),
                timestamp_ms: i as u64,
            });
        }

        let res = waiter
            .await
            .expect("waiter join")
            .expect("wait must recover from lag and match live Done state");
        assert_eq!(res.session.id, target_id);
        assert_eq!(res.matched, WaitCondition::Done);
        assert_eq!(res.session.status.state, AgentState::Done);
    }

    #[tokio::test]
    async fn attach_delivers_snapshot_broadcasts_live_output_and_tracks_client_count() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-attach.sock"));
        let sid = insert_synthetic_session(
            &mgr,
            "ff000001",
            Some("interactive"),
            ProcessState::Running { pid: 5001 },
            AgentState::Working,
        );

        // Push initial screen output before any client attaches.
        {
            let entry = mgr.lookup_entry("interactive").expect("lookup session");
            entry.process_output_chunk(b"\x1b[32mREADY_BEFORE_ATTACH\x1b[0m\r\n");
        }
        assert_eq!(
            mgr.attached_client_count("interactive")
                .expect("client count"),
            0
        );

        // Zero dimensions are rejected cleanly with INVALID_PARAMS.
        let bad_dims = mgr.attach(SessionAttachParams {
            target: "interactive".to_owned(),
            cols: 0,
            rows: 24,
        });
        assert!(
            matches!(bad_dims, Err(ref err) if err.code == error_code::INVALID_PARAMS),
            "expected INVALID_PARAMS for 0x24 attach"
        );

        // Attach client #1 and verify initial snapshot + client count.
        let mut client1 = mgr
            .attach(SessionAttachParams {
                target: "interactive".to_owned(),
                cols: 80,
                rows: 24,
            })
            .expect("attach client 1");
        assert_eq!(client1.session_id(), &sid);
        assert!(!client1.is_exited());
        assert_eq!(client1.snapshot.session_id, sid);
        assert_eq!(client1.snapshot.cols, DEFAULT_COLS);
        assert_eq!(client1.snapshot.rows, DEFAULT_ROWS);
        let snap1 = String::from_utf8_lossy(&client1.snapshot.data);
        assert!(
            snap1.contains("READY_BEFORE_ATTACH"),
            "snapshot must contain prior output, got: {snap1:?}"
        );
        assert_eq!(
            mgr.attached_client_count("interactive")
                .expect("client count"),
            1
        );

        // Attach client #2 concurrently and verify count == 2.
        let mut client2 = mgr
            .attach(SessionAttachParams {
                target: sid.as_str().to_owned(),
                cols: 80,
                rows: 24,
            })
            .expect("attach client 2");
        assert_eq!(
            mgr.attached_client_count("interactive")
                .expect("client count"),
            2
        );

        // Broadcast live PTY output: BOTH attached clients must receive the exact chunk.
        {
            let entry = mgr.lookup_entry("interactive").expect("lookup session");
            entry.process_output_chunk(b"LIVE_CHUNK_1\r\n");
        }
        let chunk1 = client1.output_rx.recv().await.expect("client 1 chunk");
        let chunk2 = client2.output_rx.recv().await.expect("client 2 chunk");
        assert_eq!(chunk1, b"LIVE_CHUNK_1\r\n");
        assert_eq!(chunk2, b"LIVE_CHUNK_1\r\n");

        // Dropping client #1 decrements attached_clients to 1 while client #2 still receives output.
        drop(client1);
        assert_eq!(
            mgr.attached_client_count("interactive")
                .expect("client count after client 1 drop"),
            1
        );
        {
            let entry = mgr.lookup_entry("interactive").expect("lookup session");
            entry.process_output_chunk(b"LIVE_CHUNK_2\r\n");
        }
        let chunk2_next = client2.output_rx.recv().await.expect("client 2 next chunk");
        assert_eq!(chunk2_next, b"LIVE_CHUNK_2\r\n");

        // Dropping client #2 returns attached_clients to 0.
        drop(client2);
        assert_eq!(
            mgr.attached_client_count("interactive")
                .expect("client count after all dropped"),
            0
        );

        // Attaching to an already-exited session still delivers its final snapshot cleanly.
        let exited_id = insert_synthetic_session(
            &mgr,
            "ff000002",
            Some("done-session"),
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 999,
            },
            AgentState::Done,
        );
        {
            let entry = mgr.lookup_entry("done-session").expect("lookup exited");
            entry.process_output_chunk(b"FINAL_OUTPUT\r\n");
        }
        let exited_attach = mgr
            .attach(SessionAttachParams {
                target: "done-session".to_owned(),
                cols: 80,
                rows: 24,
            })
            .expect("attach to exited session");
        assert_eq!(exited_attach.session_id(), &exited_id);
        assert!(exited_attach.is_exited());
        assert!(String::from_utf8_lossy(&exited_attach.snapshot.data).contains("FINAL_OUTPUT"));
        assert_eq!(mgr.attached_client_count("done-session").expect("count"), 1);
        drop(exited_attach);
        assert_eq!(mgr.attached_client_count("done-session").expect("count"), 0);
    }

    #[tokio::test]
    async fn failed_exit_persist_leaves_exit_persisted_false() {
        let tmp = crate::statefile::test_support::TempDir::new("exit-persist");
        let (store, _) = SessionStore::open(tmp.path(), 1).expect("open store");
        let id = SessionId::new("ab1200ee");
        store
            .record_event(&DaemonEvent::SessionSpawned {
                session: SessionInfo {
                    id: id.clone(),
                    address: Some("t1".to_owned()),
                    name: Some("persist-fail".to_owned()),
                    labels: BTreeMap::new(),
                    command: vec!["/bin/true".to_owned()],
                    cwd: "/tmp".to_owned(),
                    cols: DEFAULT_COLS,
                    rows: DEFAULT_ROWS,
                    created_at_ms: 10,
                    process: ProcessState::Running { pid: 4242 },
                    status: AgentStatus {
                        state: AgentState::Working,
                        app: None,
                        message: None,
                        updated_at_ms: 10,
                        attention: None,
                    },
                    meta: SessionMeta::default(),
                },
                timestamp_ms: 10,
            })
            .expect("spawn record");

        let record = crate::persist::record_path(tmp.path(), &id).expect("record path");
        std::fs::remove_file(&record).expect("remove record");
        std::fs::create_dir_all(record.join("blocker")).expect("block rename");

        let sink = EventSink {
            tx: broadcast::channel(4).0,
            store: Some(Arc::new(store)),
            recovery_store: None,
        };
        let exit_event = DaemonEvent::SessionExited {
            session_id: id.clone(),
            name: Some("persist-fail".to_owned()),
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 20,
        };
        let persist_result = sink.persist_only(&exit_event);
        assert!(
            persist_result.is_err(),
            "replacing the record with a directory must make the exit write fail"
        );

        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-exit-persist.sock"));
        insert_synthetic_session(
            &mgr,
            "ab1200ee",
            Some("persist-fail"),
            ProcessState::Running { pid: 4242 },
            AgentState::Working,
        );
        let entry = mgr.lookup_entry("ab1200ee").expect("entry");
        assert!(
            entry
                .commit_persisted_exit(persist_result, Some(0), None, 20)
                .is_err()
        );
        assert!(
            !entry.exit_persisted.load(Ordering::Acquire),
            "a failed exit write must not be marked persisted"
        );
        assert!(entry.exit_persist_failed.load(Ordering::Acquire));
        assert!(!entry.is_exited(), "session must stay running");
        assert!(!entry.is_fully_terminated());

        let shutdown = mgr.shutdown_all(false).await;
        assert!(matches!(shutdown, Err(CoreError::ExitNotPersisted)));
        assert!(!entry.exit_persisted.load(Ordering::Acquire));
        assert!(!entry.is_exited());
    }

    #[test]
    fn update_meta_and_report_update_session_meta_and_emit_events() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-meta.sock"));
        let sid = insert_synthetic_session(
            &mgr,
            "aa990001",
            Some("meta-worker"),
            ProcessState::Running { pid: 7001 },
            AgentState::Idle,
        );
        let mut rx = mgr.subscribe_events();

        // Empty agent_session_hash is rejected with INVALID_PARAMS.
        let err = mgr
            .update_meta(SessionUpdateMetaParams {
                target: "meta-worker".into(),
                agent_session_hash: Some("   ".into()),
                ..Default::default()
            })
            .expect_err("empty hash must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // Update agent kind, team, role, and hash via `update_meta`.
        let res = mgr
            .update_meta(SessionUpdateMetaParams {
                target: "meta-worker".into(),
                agent_kind: Some(AgentKind::Codex),
                team_id: Some("team-x".into()),
                team_name: Some("Team X".into()),
                role: Some(TeamRole::Lead),
                agent_session_hash: Some("codex_hash_01".into()),
                task_summary: Some("Coordinate refactor".into()),
                ..Default::default()
            })
            .expect("update_meta succeeds");
        assert_eq!(res.session.id, sid);
        assert_eq!(res.session.meta.agent_kind, Some(AgentKind::Codex));
        assert_eq!(res.session.meta.role, TeamRole::Lead);
        assert_eq!(
            res.session.meta.agent_session_hash.as_deref(),
            Some("codex_hash_01")
        );

        let ev = rx.try_recv().expect("SessionMetaUpdated emitted");
        assert!(matches!(
            ev,
            DaemonEvent::SessionMetaUpdated { ref session_id, ref meta, .. }
                if session_id == &sid && meta.agent_session_hash.as_deref() == Some("codex_hash_01")
        ));

        // `report` with `session_hash` + `task_summary` emits both StatusChanged and MetaUpdated.
        mgr.report(SessionReportParams {
            target: "meta-worker".into(),
            state: AgentState::Working,
            app: Some("codex".into()),
            message: Some("Running".into()),
            session_hash: Some("codex_hash_02".into()),
            task_summary: Some("Step 2".into()),
            choices: Vec::new(),
        })
        .expect("report with hash");

        assert!(matches!(
            rx.try_recv().expect("status event"),
            DaemonEvent::SessionStatusChanged { .. }
        ));
        assert!(matches!(
            rx.try_recv().expect("meta event"),
            DaemonEvent::SessionMetaUpdated { ref meta, .. }
                if meta.agent_session_hash.as_deref() == Some("codex_hash_02")
                    && meta.task_summary.as_deref() == Some("Step 2")
        ));
    }

    #[test]
    fn report_populates_preserves_and_clears_attention_and_scan_stuck_infers_and_autoclears() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-attention.sock"));
        let sid = insert_synthetic_session(
            &mgr,
            "cc110001",
            Some("deployer"),
            ProcessState::Running { pid: 8001 },
            AgentState::Working,
        );
        let mut rx = mgr.subscribe_events();

        // 1. Report Blocked with choices populates AttentionInfo with inferred=false.
        let r1 = mgr
            .report(SessionReportParams {
                target: "deployer".into(),
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve deploy?".into()),
                choices: vec![" y ".into(), "".into(), "n".into()],
                ..Default::default()
            })
            .expect("report blocked");
        let attn1 = r1.status.attention.expect("attention populated");
        assert_eq!(attn1.reason.as_deref(), Some("Approve deploy?"));
        assert_eq!(attn1.choices, vec!["y", "n"]);
        assert!(!attn1.inferred);
        let first_since = attn1.since_ms;

        // 2. Updating Blocked preserves original `since_ms`.
        let r2 = mgr
            .report(SessionReportParams {
                target: "deployer".into(),
                state: AgentState::Blocked,
                app: None,
                message: Some("Approve prod deploy?".into()),
                choices: vec!["yes".into(), "no".into()],
                ..Default::default()
            })
            .expect("update blocked");
        let attn2 = r2.status.attention.expect("attention still set");
        assert_eq!(attn2.since_ms, first_since);
        assert_eq!(attn2.reason.as_deref(), Some("Approve prod deploy?"));
        assert_eq!(attn2.choices, vec!["yes", "no"]);

        // 3. Transitioning to Working clears `attention`.
        let r3 = mgr
            .report(SessionReportParams {
                target: "deployer".into(),
                state: AgentState::Working,
                app: None,
                message: None,
                ..Default::default()
            })
            .expect("report working");
        assert!(r3.status.attention.is_none());

        // Drain earlier events before stuck scan.
        while rx.try_recv().is_ok() {}

        // 4. Push interactive prompt output and simulate aged `last_output_at`.
        let entry = mgr.lookup_entry("deployer").expect("entry");
        entry.process_output_chunk(b"Proceed with migration? [y/N]\r\n");
        {
            let mut guard = entry.state.lock().expect("state lock");
            guard.last_output_at = Instant::now() - Duration::from_secs(5);
        }

        let flagged = mgr.scan_stuck_sessions(Duration::from_secs(1));
        assert_eq!(flagged, 1);

        let after_scan = mgr.get("deployer").expect("get after scan").session;
        assert_eq!(after_scan.status.state, AgentState::Blocked);
        let inferred = after_scan.status.attention.expect("inferred attention");
        assert!(inferred.inferred);
        assert_eq!(
            inferred.reason.as_deref(),
            Some("Proceed with migration? [y/N]")
        );
        assert_eq!(inferred.choices, vec!["y", "n"]);

        // Verify SessionStatusChanged was broadcast for inferred transition.
        let ev = rx.try_recv().expect("inferred status changed event");
        assert!(matches!(
            ev,
            DaemonEvent::SessionStatusChanged {
                ref session_id,
                ref current,
                ..
            } if session_id == &sid
                && current.state == AgentState::Blocked
                && current.attention.as_ref().is_some_and(|a| a.inferred)
        ));

        // 5. New PTY output automatically clears inferred Blocked back to Working.
        let cleared = entry
            .record_pty_output(true)
            .expect("inferred attention must auto-clear on new output");
        assert_eq!(cleared.0.state, AgentState::Blocked);
        assert_eq!(cleared.1.state, AgentState::Working);
        assert!(cleared.1.attention.is_none());
    }

    #[test]
    fn short_address_parsing_formatting_and_monotonic_persistence_never_reuse() {
        assert_eq!(parse_short_address("t1"), Some(1));
        assert_eq!(parse_short_address("T42"), Some(42));
        assert_eq!(parse_short_address("  t100  "), Some(100));
        for bad in ["", "t", "t0", "t01", "T00", "x1", "t-1", "t1a", "1"] {
            assert_eq!(parse_short_address(bad), None, "expected None for {bad:?}");
        }
        assert_eq!(format_short_address(7), "t7");

        // Monotonic assignment seeded from persisted SessionStore never reuses exited/removed
        // short addresses even across daemon restarts.
        let tmp = crate::statefile::test_support::TempDir::new("mono-addr");
        let (store1, _) = SessionStore::open(tmp.path(), 100).expect("open store 1");
        let store1 = Arc::new(store1);
        let mgr1 = SessionManager::with_store(tmp.path().join("d.sock"), Some(Arc::clone(&store1)));

        let s1 = mgr1.insert_test_session(
            "aa000001",
            Some("first"),
            ProcessState::Running { pid: 10 },
            AgentState::Idle,
        );
        let info1 = mgr1.get(s1.as_str()).expect("get s1").session;
        assert_eq!(info1.address.as_deref(), Some("t1"));
        store1
            .record_event(&DaemonEvent::SessionSpawned {
                session: info1,
                timestamp_ms: 101,
            })
            .expect("persist s1");

        let s2 = mgr1.insert_test_session(
            "aa000002",
            Some("second"),
            ProcessState::Running { pid: 11 },
            AgentState::Idle,
        );
        let info2 = mgr1.get(s2.as_str()).expect("get s2").session;
        assert_eq!(info2.address.as_deref(), Some("t2"));
        store1
            .record_event(&DaemonEvent::SessionSpawned {
                session: info2,
                timestamp_ms: 102,
            })
            .expect("persist s2");

        // Exit and remove both t1 and t2, then reopen store (simulating daemon restart).
        store1
            .record_event(&DaemonEvent::SessionExited {
                session_id: s1.clone(),
                name: Some("first".into()),
                exit_code: Some(0),
                signal: None,
                timestamp_ms: 110,
            })
            .expect("persist exit s1");
        store1
            .record_event(&DaemonEvent::SessionRemoved {
                session_id: s1,
                name: Some("first".into()),
                timestamp_ms: 111,
            })
            .expect("persist remove s1");
        store1
            .record_event(&DaemonEvent::SessionExited {
                session_id: s2.clone(),
                name: Some("second".into()),
                exit_code: Some(0),
                signal: None,
                timestamp_ms: 112,
            })
            .expect("persist exit s2");
        store1
            .record_event(&DaemonEvent::SessionRemoved {
                session_id: s2,
                name: Some("second".into()),
                timestamp_ms: 113,
            })
            .expect("persist remove s2");

        drop(mgr1);
        drop(store1);

        let (store2, _) = SessionStore::open(tmp.path(), 200).expect("reopen store 2");
        assert_eq!(store2.max_short_address(), 2);
        let mgr2 = SessionManager::with_store(tmp.path().join("d.sock"), Some(Arc::new(store2)));
        let s3 = mgr2.insert_test_session(
            "aa000003",
            Some("third"),
            ProcessState::Running { pid: 12 },
            AgentState::Idle,
        );
        assert_eq!(
            mgr2.get(s3.as_str())
                .expect("get s3")
                .session
                .address
                .as_deref(),
            Some("t3"),
            "short address counter must resume strictly above persisted max (t2 -> t3)"
        );
    }

    #[test]
    fn target_resolution_short_address_local_prefix_exited_rejection_and_ambiguity() {
        let id_live = SessionId::new("ab120001");
        let id_exited_same_name = SessionId::new("ab129999");
        let id_only_exited = SessionId::new("cd340001");

        let candidates = [
            TargetCandidate {
                id: &id_exited_same_name,
                address: Some("t1"),
                name: Some("worker"),
                is_exited: true,
            },
            TargetCandidate {
                id: &id_live,
                address: Some("t2"),
                name: Some("worker"),
                is_exited: false,
            },
            TargetCandidate {
                id: &id_only_exited,
                address: Some("t3"),
                name: Some("retired"),
                is_exited: true,
            },
        ];

        // Exact short address (case-insensitive) and `local:` prefix.
        assert_eq!(
            resolve_target_candidates(candidates, "t2", TargetLookupPolicy::LiveOnly)
                .expect("t2 live"),
            id_live
        );
        assert_eq!(
            resolve_target_candidates(candidates, "T2", TargetLookupPolicy::LiveOnly)
                .expect("T2 case-insensitive"),
            id_live
        );
        assert_eq!(
            resolve_target_candidates(candidates, "local:t2", TargetLookupPolicy::LiveOnly)
                .expect("local:t2"),
            id_live
        );
        assert_eq!(
            resolve_target_candidates(candidates, "LOCAL:T2", TargetLookupPolicy::LiveOnly)
                .expect("LOCAL:T2"),
            id_live
        );

        // Empty `local:` target fails with INVALID_PARAMS.
        let empty_local =
            resolve_target_candidates(candidates, "local:", TargetLookupPolicy::LiveOnly)
                .expect_err("empty local: must fail");
        assert_eq!(empty_local.code, error_code::INVALID_PARAMS);

        // Name matching BOTH a live and an older exited session prefers live cleanly.
        assert_eq!(
            resolve_target_candidates(candidates, "worker", TargetLookupPolicy::LiveOnly)
                .expect("prefer live worker"),
            id_live
        );
        assert_eq!(
            resolve_target_candidates(candidates, "worker", TargetLookupPolicy::PreferLive)
                .expect("prefer live worker on PreferLive"),
            id_live
        );

        // Live-only operations NEVER reuse exited targets: return SESSION_ALREADY_EXITED.
        for exited_target in ["t1", "T1", "local:t1", "t3", "retired", "cd340001", "cd34"] {
            let err =
                resolve_target_candidates(candidates, exited_target, TargetLookupPolicy::LiveOnly)
                    .expect_err("exited target must be rejected on LiveOnly");
            assert_eq!(
                err.code,
                error_code::SESSION_ALREADY_EXITED,
                "target={exited_target:?}, err={err:?}"
            );
        }

        // Read/get (`PreferLive`) can still inspect exited sessions cleanly by short address.
        assert_eq!(
            resolve_target_candidates(candidates, "t3", TargetLookupPolicy::PreferLive)
                .expect("read exited t3"),
            id_only_exited
        );

        // Ambiguous prefix NEVER auto-selects (even when one match is live and one is exited!).
        let ambig = resolve_target_candidates(candidates, "ab12", TargetLookupPolicy::LiveOnly)
            .expect_err("ambiguous prefix must error");
        assert_eq!(ambig.code, error_code::AMBIGUOUS_TARGET);
        assert!(
            ambig.message.contains("ab120001") && ambig.message.contains("ab129999"),
            "ambiguous error message must list candidates: {}",
            ambig.message
        );
    }

    #[test]
    fn label_validation_parsing_filtering_and_session_label_rpc_work_end_to_end() {
        // Valid keys & values.
        for ok_key in ["env", "app.kubernetes.io/name", "team_1-a", &"k".repeat(64)] {
            assert!(validate_label_key(ok_key).is_ok(), "key={ok_key:?}");
        }
        for bad_key in [
            "",
            "has space",
            "bad=key",
            "bad:key",
            "unicode-鍵",
            &"k".repeat(65),
        ] {
            assert!(validate_label_key(bad_key).is_err(), "key={bad_key:?}");
        }

        for ok_val in ["", "prod", "hello world 🚀", &"v".repeat(256)] {
            assert!(validate_label_value(ok_val).is_ok(), "val={ok_val:?}");
        }
        for bad_val in ["line1\nline2", "tab\tval", "nul\0byte", &"v".repeat(257)] {
            assert!(validate_label_value(bad_val).is_err(), "val={bad_val:?}");
        }

        assert_eq!(
            parse_label_kv("env=prod").expect("kv"),
            ("env".to_owned(), "prod".to_owned())
        );
        assert_eq!(
            parse_label_kv("expr=a=b=c").expect("kv with = in value"),
            ("expr".to_owned(), "a=b=c".to_owned())
        );
        assert!(parse_label_kv("no_equals").is_err());

        let f_eq = parse_label_filter("env=prod").expect("eq filter");
        let f_exists = parse_label_filter("role").expect("exists filter");
        assert_eq!(f_eq, LabelFilter::Equals("env".into(), "prod".into()));
        assert_eq!(f_exists, LabelFilter::Exists("role".into()));

        let labels = BTreeMap::from([
            ("env".to_owned(), "prod".to_owned()),
            ("role".to_owned(), "worker".to_owned()),
        ]);
        assert!(labels_match_filters(
            &labels,
            &[f_eq.clone(), f_exists.clone()]
        ));
        assert!(!labels_match_filters(
            &labels,
            &[LabelFilter::Equals("env".into(), "dev".into())]
        ));
        assert!(!labels_match_filters(
            &labels,
            &[LabelFilter::Exists("missing".into())]
        ));

        // End-to-end SessionManager::update_labels + persistence + event broadcast.
        let tmp = crate::statefile::test_support::TempDir::new("labels-rpc");
        let (store, _) = SessionStore::open(tmp.path(), 100).expect("open store");
        let store = Arc::new(store);
        let mgr = SessionManager::with_store(tmp.path().join("d.sock"), Some(Arc::clone(&store)));
        let mut rx = mgr.subscribe_events();

        let sid = mgr.insert_test_session(
            "ff112233",
            Some("labeled"),
            ProcessState::Running { pid: 500 },
            AgentState::Idle,
        );
        let initial = mgr.get("t1").expect("get by t1").session;
        store
            .record_event(&DaemonEvent::SessionSpawned {
                session: initial,
                timestamp_ms: 101,
            })
            .expect("persist spawn");

        // Rejects empty set + remove.
        let empty_err = mgr
            .update_labels(SessionLabelParams {
                target: "t1".into(),
                set: BTreeMap::new(),
                remove: Vec::new(),
            })
            .expect_err("empty label op must error");
        assert_eq!(empty_err.code, error_code::INVALID_PARAMS);

        // Rejects conflicting set + remove on same key.
        let conflict_err = mgr
            .update_labels(SessionLabelParams {
                target: "t1".into(),
                set: BTreeMap::from([("env".into(), "dev".into())]),
                remove: vec!["env".into()],
            })
            .expect_err("conflicting set+remove must error");
        assert_eq!(conflict_err.code, error_code::INVALID_PARAMS);

        // Set labels by short address `t1`.
        let set_res = mgr
            .update_labels(SessionLabelParams {
                target: "t1".into(),
                set: BTreeMap::from([
                    ("env".into(), "dev".into()),
                    ("role".into(), "worker".into()),
                ]),
                remove: Vec::new(),
            })
            .expect("set labels");
        assert_eq!(set_res.session_id, sid);
        assert_eq!(set_res.address.as_deref(), Some("t1"));
        assert_eq!(set_res.labels.get("env").map(String::as_str), Some("dev"));
        assert_eq!(
            set_res.labels.get("role").map(String::as_str),
            Some("worker")
        );

        let ev = rx.try_recv().expect("SessionMetaUpdated event");
        assert!(matches!(
            ev,
            DaemonEvent::SessionMetaUpdated {
                ref session_id,
                labels: Some(ref lbls),
                ..
            } if session_id == &sid && lbls.get("env").map(String::as_str) == Some("dev")
        ));

        // Update + remove via `local:t1`, then verify persisted record on disk.
        let mod_res = mgr
            .update_labels(SessionLabelParams {
                target: "local:t1".into(),
                set: BTreeMap::from([("stage".into(), "qa".into())]),
                remove: vec!["env".into()],
            })
            .expect("modify labels");
        assert!(!mod_res.labels.contains_key("env"));
        assert_eq!(mod_res.labels.get("stage").map(String::as_str), Some("qa"));
        assert_eq!(
            mod_res.labels.get("role").map(String::as_str),
            Some("worker")
        );

        let scan = crate::persist::scan_records(tmp.path()).expect("scan records");
        assert_eq!(scan.records.len(), 1);
        assert_eq!(scan.records[0].address.as_deref(), Some("t1"));
        assert_eq!(scan.records[0].labels, mod_res.labels);
    }

    struct SharedBufferWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBufferWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .expect("shared writer lock")
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn insert_delivery_test_session(
        mgr: &SessionManager,
        id: &str,
        name: Option<&str>,
        state: AgentState,
    ) -> (SessionId, Arc<Mutex<Vec<u8>>>) {
        let sid = mgr.insert_test_session(id, name, ProcessState::Running { pid: 1234 }, state);
        let written = Arc::new(Mutex::new(Vec::new()));
        let entry = mgr.lookup_entry(id).expect("lookup inserted session");
        *entry.pty.lock().expect("pty lock") = Some(PtyHandles {
            master: None,
            writer: Box::new(SharedBufferWriter(Arc::clone(&written))),
        });
        (sid, written)
    }

    #[tokio::test]
    async fn deliver_immediate_dedupe_blocked_guard_and_validation() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/w-deliver-u1.sock"));
        let (sid, written) = insert_delivery_test_session(&mgr, "s1", Some("w1"), AgentState::Idle);

        // Validation: empty text with no_enter=true is rejected.
        let err = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: String::new(),
                no_enter: true,
                ..Default::default()
            })
            .await
            .expect_err("empty payload must error");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // Validation: blank idempotency_key is rejected.
        let key_err = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "hi".into(),
                idempotency_key: Some("   ".into()),
                ..Default::default()
            })
            .await
            .expect_err("blank idempotency_key must error");
        assert_eq!(key_err.code, error_code::INVALID_PARAMS);

        // Immediate delivery when no user draft is active.
        let sent = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "echo hi".into(),
                idempotency_key: Some("evt-1".into()),
                ..Default::default()
            })
            .await
            .expect("immediate deliver");
        assert_eq!(sent.session_id, sid);
        assert_eq!(sent.status, DeliveryStatus::Sent);
        assert_eq!(sent.bytes_written, b"echo hi\r".len());
        assert_eq!(sent.queued_depth, 0);
        assert_eq!(written.lock().unwrap().as_slice(), b"echo hi\r");

        // Duplicate idempotency_key is ignored with zero extra writes.
        let dup = mgr
            .deliver(SessionDeliverParams {
                target: "local:t1".into(),
                text: "echo hi".into(),
                idempotency_key: Some("evt-1".into()),
                ..Default::default()
            })
            .await
            .expect("duplicate deliver");
        assert_eq!(dup.status, DeliveryStatus::DuplicateIgnored);
        assert_eq!(dup.bytes_written, 0);
        assert_eq!(written.lock().unwrap().as_slice(), b"echo hi\r");

        // Blocked session refuses automated delivery by default (zero bytes written).
        mgr.report(SessionReportParams {
            target: "t1".into(),
            state: AgentState::Blocked,
            message: Some("Approve?".into()),
            ..Default::default()
        })
        .expect("report blocked");

        let refused = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "y".into(),
                idempotency_key: Some("evt-blocked".into()),
                ..Default::default()
            })
            .await
            .expect("blocked deliver");
        assert_eq!(refused.status, DeliveryStatus::BlockedRefused);
        assert_eq!(refused.bytes_written, 0);
        assert!(refused.reason.is_some());
        assert_eq!(written.lock().unwrap().as_slice(), b"echo hi\r");

        // Refused key was NOT recorded as delivered, so explicit allow_while_blocked can send it.
        let allowed = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "y".into(),
                idempotency_key: Some("evt-blocked".into()),
                allow_while_blocked: true,
                ..Default::default()
            })
            .await
            .expect("explicit override deliver");
        assert_eq!(allowed.status, DeliveryStatus::Sent);
        assert_eq!(allowed.bytes_written, 2);
        assert_eq!(written.lock().unwrap().as_slice(), b"echo hi\ry\r");

        // Exited session is strictly refused with SESSION_ALREADY_EXITED (LiveOnly).
        mgr.mark_test_session_exited("t1", 0);
        let exited_err = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "after exit".into(),
                ..Default::default()
            })
            .await
            .expect_err("exited target must fail");
        assert_eq!(exited_err.code, error_code::SESSION_ALREADY_EXITED);
    }

    #[tokio::test]
    async fn deliver_defers_behind_draft_preserves_fifo_and_flushes_on_submit() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from("/tmp/w-deliver-u2.sock")));
        let (sid, written) = insert_delivery_test_session(&mgr, "s2", Some("w2"), AgentState::Idle);

        // User starts typing a partial draft (no Enter).
        mgr.write_raw_input(&sid, b"git sta")
            .expect("write partial draft");

        // Enqueue 3 concurrent automated deliveries in FIFO order while draft is active.
        let mgr1 = Arc::clone(&mgr);
        let h1 = tokio::spawn(async move {
            mgr1.deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "MSG1".into(),
                quiet_ms: Some(5_000),
                timeout_ms: Some(3_000),
                ..Default::default()
            })
            .await
        });

        // Wait until h1 is queued so FIFO order is deterministic.
        let entry = mgr.lookup_entry("t1").expect("lookup t1");
        let deadline = Instant::now() + Duration::from_secs(1);
        while entry.delivery.queued_len() < 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(entry.delivery.queued_len(), 1);

        let mgr2 = Arc::clone(&mgr);
        let h2 = tokio::spawn(async move {
            mgr2.deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "MSG2".into(),
                quiet_ms: Some(5_000),
                timeout_ms: Some(3_000),
                ..Default::default()
            })
            .await
        });
        while entry.delivery.queued_len() < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(entry.delivery.queued_len(), 2);

        // Verify zero automated bytes leaked while user is still typing.
        assert_eq!(written.lock().unwrap().as_slice(), b"git sta");

        // User clears line with Ctrl-U -> both queued deliveries flush immediately in FIFO order!
        mgr.write_raw_input(&sid, &[0x15]).expect("write Ctrl-U");

        let r1 = h1.await.unwrap().expect("r1");
        let r2 = h2.await.unwrap().expect("r2");
        assert_eq!(r1.status, DeliveryStatus::Sent);
        assert_eq!(r2.status, DeliveryStatus::Sent);
        assert_eq!(
            written.lock().unwrap().as_slice(),
            b"git sta\x15MSG1\rMSG2\r"
        );
    }

    #[tokio::test]
    async fn deliver_timeout_nonblocking_queue_cancel_blocked_mid_queue_and_paste_disconnect() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from("/tmp/w-deliver-u3.sock")));
        let (sid, written) = insert_delivery_test_session(&mgr, "s3", Some("w3"), AgentState::Idle);

        // Attach a client and open bracketed paste without closing it.
        let attach = mgr
            .attach(SessionAttachParams {
                target: "t1".into(),
                cols: 80,
                rows: 24,
            })
            .expect("attach");
        mgr.write_raw_input(&sid, b"\x1b[200~pasting...")
            .expect("open paste");

        // 1. Timeout while bracketed paste is open -> TimedOut, zero bytes leaked.
        let timed = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "SHOULD_TIMEOUT".into(),
                idempotency_key: Some("k-timeout".into()),
                quiet_ms: Some(10),
                timeout_ms: Some(80),
                ..Default::default()
            })
            .await
            .expect("timeout deliver");
        assert_eq!(timed.status, DeliveryStatus::TimedOut);
        assert_eq!(timed.bytes_written, 0);
        assert_eq!(written.lock().unwrap().as_slice(), b"\x1b[200~pasting...");

        // 2. Non-blocking queue (`timeout_ms = 0`) + duplicate detection + explicit cancel.
        let queued = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "BG_MSG".into(),
                idempotency_key: Some("k-bg".into()),
                quiet_ms: Some(10),
                timeout_ms: Some(0),
                ..Default::default()
            })
            .await
            .expect("queued deliver");
        assert_eq!(queued.status, DeliveryStatus::Queued);
        assert_eq!(queued.bytes_written, 0);
        assert_eq!(queued.queued_depth, 1);

        let dup_queued = mgr
            .deliver(SessionDeliverParams {
                target: "t1".into(),
                text: "BG_MSG".into(),
                idempotency_key: Some("k-bg".into()),
                quiet_ms: Some(10),
                timeout_ms: Some(0),
                ..Default::default()
            })
            .await
            .expect("dup queued");
        assert_eq!(dup_queued.status, DeliveryStatus::DuplicateIgnored);

        let cancel = mgr
            .deliver_cancel(SessionDeliverCancelParams {
                target: "t1".into(),
                delivery_id: Some(queued.delivery_id.clone()),
            })
            .expect("cancel queued");
        assert_eq!(cancel.cancelled, 1);

        // 3. Disconnect of last attached client clears wedged bracketed paste and flushes queued delivery!
        let mgr_d = Arc::clone(&mgr);
        let flush_handle = tokio::spawn(async move {
            mgr_d
                .deliver(SessionDeliverParams {
                    target: "t1".into(),
                    text: "AFTER_DISCONNECT".into(),
                    quiet_ms: Some(20),
                    timeout_ms: Some(2_000),
                    ..Default::default()
                })
                .await
        });
        let entry = mgr.lookup_entry("t1").expect("lookup t1");
        let deadline = Instant::now() + Duration::from_secs(1);
        while entry.delivery.queued_len() < 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(entry.delivery.queued_len(), 1);
        // Drop the sole AttachSession -> clears wedged bracketed paste!
        drop(attach);

        let flushed = flush_handle.await.unwrap().expect("flushed");
        assert_eq!(flushed.status, DeliveryStatus::Sent);
        assert_eq!(
            written.lock().unwrap().as_slice(),
            b"\x1b[200~pasting...AFTER_DISCONNECT\r"
        );

        // 4. Transitioning to Blocked while a delivery is queued refuses it with BlockedRefused.
        mgr.write_raw_input(&sid, b"typing").expect("draft");
        let mgr_b = Arc::clone(&mgr);
        let blocked_wait = tokio::spawn(async move {
            mgr_b
                .deliver(SessionDeliverParams {
                    target: "t1".into(),
                    text: "AUTO_Y".into(),
                    quiet_ms: Some(5_000),
                    timeout_ms: Some(2_000),
                    ..Default::default()
                })
                .await
        });
        while entry.delivery.queued_len() < 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        mgr.report(SessionReportParams {
            target: "t1".into(),
            state: AgentState::Blocked,
            ..Default::default()
        })
        .expect("report blocked");

        let refused = blocked_wait.await.unwrap().expect("blocked mid-queue");
        assert_eq!(refused.status, DeliveryStatus::BlockedRefused);
        assert_eq!(refused.bytes_written, 0);
        assert_eq!(
            written.lock().unwrap().as_slice(),
            b"\x1b[200~pasting...AFTER_DISCONNECT\rtyping"
        );
    }

    #[tokio::test]
    async fn supervise_validates_inputs_deduplicates_targets_and_expands_parent() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from("/tmp/w-sup-unit.sock")));

        // 1. Neither targets nor parent -> INVALID_PARAMS.
        let err = mgr
            .supervise(SessionSuperviseParams::default())
            .await
            .expect_err("empty targets and no parent must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // 2. Empty supervision_id -> INVALID_PARAMS.
        let err = mgr
            .supervise(SessionSuperviseParams {
                supervision_id: Some("   ".into()),
                targets: vec!["t1".into()],
                ..Default::default()
            })
            .await
            .expect_err("blank supervision_id must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // 3. report_interval_ms == 0 -> INVALID_PARAMS.
        let err = mgr
            .supervise(SessionSuperviseParams {
                targets: vec!["t1".into()],
                report_interval_ms: Some(0),
                ..Default::default()
            })
            .await
            .expect_err("zero report_interval_ms must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // 4. Invalid regex -> INVALID_PARAMS.
        let err = mgr
            .supervise(SessionSuperviseParams {
                targets: vec!["t1".into()],
                output_match: Some(wells_protocol::OutputCondition {
                    pattern: "(unclosed".into(),
                    regex: true,
                    raw: false,
                }),
                ..Default::default()
            })
            .await
            .expect_err("invalid regex must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        // Insert parent (t1) and two exited children (t2 ok, t3 failed).
        let parent_id = mgr.insert_test_session(
            "parent01",
            Some("lead"),
            ProcessState::Running { pid: 1000 },
            AgentState::Working,
        );
        // Parent with no children yet -> INVALID_PARAMS.
        let err = mgr
            .supervise(SessionSuperviseParams {
                parent: Some("lead".into()),
                ..Default::default()
            })
            .await
            .expect_err("parent without children must fail");
        assert_eq!(err.code, error_code::INVALID_PARAMS);

        let c1 = mgr.insert_test_session(
            "child001",
            Some("w1"),
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 100,
            },
            AgentState::Idle,
        );
        let c2 = mgr.insert_test_session(
            "child002",
            Some("w2"),
            ProcessState::Exited {
                exit_code: Some(5),
                signal: None,
                exited_at_ms: 200,
            },
            AgentState::Idle,
        );
        for cid in [&c1, &c2] {
            mgr.update_meta(SessionUpdateMetaParams {
                target: cid.0.clone(),
                parent_session_id: Some(parent_id.clone()),
                ..Default::default()
            })
            .expect("bind parent_session_id");
        }

        // Deduplicates explicit targets (`w1` and `child001` resolve to the same child).
        let dedup = mgr
            .supervise(SessionSuperviseParams {
                targets: vec!["w1".into(), "child001".into()],
                ..Default::default()
            })
            .await
            .expect("dedup supervise");
        assert_eq!(dedup.status, SuperviseStatus::Completed);
        assert_eq!(dedup.children.len(), 1);
        assert_eq!(dedup.children[0].exit_code, Some(0));
        assert_eq!(dedup.parent_session_id, Some(parent_id.clone()));

        // Parent expansion picks up both children; non-zero child causes Failed status.
        let by_parent = mgr
            .supervise(SessionSuperviseParams {
                parent: Some("lead".into()),
                ..Default::default()
            })
            .await
            .expect("parent supervise");
        assert_eq!(by_parent.status, SuperviseStatus::Failed);
        assert_eq!(by_parent.children.len(), 2);
        assert_eq!(by_parent.children[0].exit_code, Some(0));
        assert_eq!(by_parent.children[1].exit_code, Some(5));
        assert_eq!(by_parent.trigger_session_id, Some(c2));
    }

    #[tokio::test]
    async fn supervise_cancel_rejects_duplicate_id_and_cancels_active_wait() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from("/tmp/w-sup-cancel.sock")));
        let _c1 = mgr.insert_test_session(
            "live0001",
            Some("runner"),
            ProcessState::Running { pid: 0 },
            AgentState::Working,
        );

        let mgr_a = Arc::clone(&mgr);
        let sup_task = tokio::spawn(async move {
            mgr_a
                .supervise(SessionSuperviseParams {
                    supervision_id: Some("sup-custom".into()),
                    targets: vec!["runner".into()],
                    timeout_ms: Some(5_000),
                    ..Default::default()
                })
                .await
        });

        let deadline = Instant::now() + Duration::from_secs(1);
        while !mgr.supervisions.lock().unwrap().contains_key("sup-custom")
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(mgr.supervisions.lock().unwrap().contains_key("sup-custom"));

        // Duplicate active supervision_id -> INVALID_STATE.
        let dup_err = mgr
            .supervise(SessionSuperviseParams {
                supervision_id: Some("sup-custom".into()),
                targets: vec!["runner".into()],
                ..Default::default()
            })
            .await
            .expect_err("duplicate active supervision_id must fail");
        assert_eq!(dup_err.code, error_code::INVALID_STATE);

        // Blank supervision_id on cancel -> INVALID_PARAMS.
        let bad_cancel = mgr
            .supervise_cancel(SessionSuperviseCancelParams {
                supervision_id: Some("   ".into()),
                ..Default::default()
            })
            .await
            .expect_err("blank cancel id must fail");
        assert_eq!(bad_cancel.code, error_code::INVALID_PARAMS);

        // Cancel active supervision cleanly.
        let cancelled = mgr
            .supervise_cancel(SessionSuperviseCancelParams {
                supervision_id: Some("sup-custom".into()),
                interrupt_children: false,
                grace_ms: None,
                force: false,
            })
            .await
            .expect("cancel active supervision");
        assert_eq!(cancelled.cancelled_count, 1);
        assert_eq!(cancelled.cancelled_ids, vec!["sup-custom".to_owned()]);

        let sup_res = sup_task
            .await
            .expect("join supervise")
            .expect("supervise interrupted result");
        assert_eq!(sup_res.status, SuperviseStatus::Interrupted);
        assert_eq!(sup_res.supervision_id, "sup-custom");
    }

    #[tokio::test]
    async fn parent_notify_toggle_and_draft_safe_dispatcher_unit() {
        let mgr = Arc::new(SessionManager::new(PathBuf::from("/tmp/w-pnotify.sock")));
        let (parent_id, written) =
            insert_delivery_test_session(&mgr, "parent01", Some("lead"), AgentState::Working);
        let child_id = mgr.insert_test_session(
            "child001",
            Some("worker"),
            ProcessState::Running { pid: 0 },
            AgentState::Working,
        );
        mgr.update_meta(SessionUpdateMetaParams {
            target: child_id.0.clone(),
            parent_session_id: Some(parent_id.clone()),
            ..Default::default()
        })
        .expect("bind parent");

        // Default is enabled; query returns enabled=true.
        let initial = mgr
            .parent_notify(SessionParentNotifyParams {
                target: "lead".into(),
                enabled: None,
                quiet_ms: None,
            })
            .expect("query parent_notify");
        assert!(initial.enabled);
        assert_eq!(initial.quiet_ms, DEFAULT_DELIVERY_QUIET_MS);

        // Start ParentNotificationDispatcher.
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let dispatcher =
            crate::supervision::ParentNotificationDispatcher::spawn(Arc::clone(&mgr), shutdown_rx);

        // Disable parent notifications -> child Blocked MUST inject 0 bytes.
        let off = mgr
            .parent_notify(SessionParentNotifyParams {
                target: "lead".into(),
                enabled: Some(false),
                quiet_ms: Some(50),
            })
            .expect("disable parent_notify");
        assert!(!off.enabled);
        assert_eq!(off.quiet_ms, 50);

        mgr.report(SessionReportParams {
            target: "worker".into(),
            state: AgentState::Blocked,
            message: Some("Hidden prompt".into()),
            ..Default::default()
        })
        .expect("child blocked while notify off");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            written.lock().unwrap().is_empty(),
            "parent notify disabled must inject zero bytes"
        );

        // Re-enable parent notifications and start a user draft in parent -> notification defers!
        mgr.parent_notify(SessionParentNotifyParams {
            target: "lead".into(),
            enabled: Some(true),
            quiet_ms: Some(5_000),
        })
        .expect("enable parent_notify");
        mgr.write_raw_input(&parent_id, b"draft")
            .expect("user draft in parent");

        mgr.mark_test_session_exited("worker", 0);
        // Wait for dispatcher to enqueue notification behind draft.
        let parent_entry = mgr.lookup_entry("lead").expect("lookup lead");
        let deadline = Instant::now() + Duration::from_secs(1);
        while parent_entry.delivery.queued_len() < 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(parent_entry.delivery.queued_len(), 1);
        assert_eq!(
            written.lock().unwrap().as_slice(),
            b"draft",
            "child exit notification must NOT corrupt active parent draft"
        );

        // User submits draft (`\r`) -> queued parent notification flushes cleanly right after `\r`!
        mgr.write_raw_input(&parent_id, b"\r")
            .expect("submit draft");
        let flush_deadline = Instant::now() + Duration::from_secs(1);
        while parent_entry.delivery.queued_len() > 0 && Instant::now() < flush_deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let final_bytes = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        assert!(
            final_bytes.starts_with("draft\r[wells] child worker (t2) exited (code=0)\r"),
            "unexpected parent PTY stream: {final_bytes:?}"
        );

        let _ = shutdown_tx.send(true);
        let _ = dispatcher.await;
    }

    #[test]
    fn canonical_parent_id_resolves_names_and_addresses_and_keeps_unknown_values() {
        let mgr = SessionManager::new(PathBuf::from("/tmp/wells-unit-parent.sock"));
        let lead = mgr.insert_test_session(
            "lead0001",
            Some("lead"),
            ProcessState::Running { pid: 1000 },
            AgentState::Working,
        );
        assert_eq!(
            mgr.canonical_parent_id(Some("lead".into())),
            Some(lead.clone())
        );
        assert_eq!(
            mgr.canonical_parent_id(Some("t1".into())),
            Some(lead.clone())
        );
        assert_eq!(mgr.canonical_parent_id(Some(" lead00 ".into())), Some(lead));
        assert_eq!(
            mgr.canonical_parent_id(Some("remote-parent".into())),
            Some(SessionId::new("remote-parent"))
        );
        assert_eq!(mgr.canonical_parent_id(Some("  ".into())), None);
        assert_eq!(mgr.canonical_parent_id(None), None);
    }
}

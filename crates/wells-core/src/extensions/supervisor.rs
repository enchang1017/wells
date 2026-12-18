use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::approvals::now_ms;
use super::messages::{Inbound, Outbound, PanelItem, RateLimiter, encode_outbound, parse_inbound};
use super::process::{ChildHandle, LaunchSpec, ReaderEvent, append_log, send_line, spawn_child};

const MAX_RECENT_ERRORS: usize = 10;
const TICK: Duration = Duration::from_millis(20);
const MAX_EVENTS_PER_TICK: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Running,
    Backoff,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelContent {
    pub title: Option<String>,
    pub message: Option<String>,
    pub items: Vec<PanelItem>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub phase: Phase,
    pub pid: Option<u32>,
    pub restarts: u32,
    pub last_error: Option<String>,
    pub recent_errors: Vec<String>,
    pub dropped_messages: u64,
    pub received_messages: u64,
    pub panels: BTreeMap<String, PanelContent>,
    pub generation: u64,
}

impl Default for RuntimeSnapshot {
    fn default() -> Self {
        Self {
            phase: Phase::Starting,
            pid: None,
            restarts: 0,
            last_error: None,
            recent_errors: Vec::new(),
            dropped_messages: 0,
            received_messages: 0,
            panels: BTreeMap::new(),
            generation: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SupervisorConfig {
    pub ping_interval: Duration,
    pub hang_timeout: Duration,
    pub max_restarts: u32,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    pub stable_after: Duration,
    pub shutdown_grace: Duration,
    pub rate_capacity: u32,
    pub rate_per_second: u32,
    pub flood_limit: u64,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(5),
            hang_timeout: Duration::from_secs(15),
            max_restarts: 3,
            backoff_base: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            stable_after: Duration::from_secs(60),
            shutdown_grace: Duration::from_secs(1),
            rate_capacity: 40,
            rate_per_second: 20,
            flood_limit: 500,
        }
    }
}

#[must_use]
pub fn restart_delay(failures: u32, config: &SupervisorConfig) -> Option<Duration> {
    if failures == 0 || failures > config.max_restarts {
        return None;
    }
    let factor = 2u32.saturating_pow(failures - 1);
    Some(
        config
            .backoff_base
            .saturating_mul(factor)
            .min(config.backoff_max),
    )
}

pub type Launcher = Box<dyn FnMut() -> Result<LaunchSpec, String> + Send>;

#[derive(Default)]
struct Shared {
    runtime: RuntimeSnapshot,
    outbox: Option<SyncSender<String>>,
    states: BTreeMap<String, String>,
}

impl Shared {
    fn touch(&mut self) {
        self.runtime.generation += 1;
    }

    fn record_error(&mut self, error: String) {
        if self.runtime.recent_errors.len() >= MAX_RECENT_ERRORS {
            self.runtime.recent_errors.remove(0);
        }
        self.runtime.recent_errors.push(error.clone());
        self.runtime.last_error = Some(error);
        self.touch();
    }

    fn set_phase(&mut self, phase: Phase, pid: Option<u32>) {
        self.runtime.phase = phase;
        self.runtime.pid = pid;
        self.touch();
    }
}

struct Context {
    name: String,
    panels: Vec<String>,
    hello: Outbound,
    config: SupervisorConfig,
    log_path: PathBuf,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
}

impl Context {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct Supervisor {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    thread: Option<JoinHandle<()>>,
}

pub struct SupervisorSpec {
    pub name: String,
    pub panels: Vec<String>,
    pub hello: Outbound,
    pub config: SupervisorConfig,
    pub log_path: PathBuf,
}

impl Supervisor {
    #[must_use]
    pub fn start(spec: SupervisorSpec, launcher: Launcher) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let context = Context {
            name: spec.name,
            panels: spec.panels,
            hello: spec.hello,
            config: spec.config,
            log_path: spec.log_path,
            stop: Arc::clone(&stop),
            shared: Arc::clone(&shared),
        };
        let thread = thread::Builder::new()
            .name(format!("wells-ext-{}", context.name))
            .spawn(move || supervise(&context, launcher))
            .ok();
        Self {
            stop,
            shared,
            thread,
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> RuntimeSnapshot {
        lock(&self.shared).runtime.clone()
    }

    pub fn send(&self, message: &Outbound) -> Result<(), String> {
        let shared = lock(&self.shared);
        let outbox = shared.outbox.as_ref().ok_or("extension is not running")?;
        send_line(outbox, encode_outbound(message))
    }

    pub fn publish_state(&self, scope: &str, line: String) {
        let mut shared = lock(&self.shared);
        if shared.states.get(scope) == Some(&line) {
            return;
        }
        if let Some(outbox) = &shared.outbox {
            let _ = send_line(outbox, line.clone());
        }
        shared.states.insert(scope.to_owned(), line);
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn join(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.join();
    }
}

enum RunOutcome {
    Stopped,
    Failed(String),
}

fn supervise(context: &Context, mut launcher: Launcher) {
    let mut failures = 0u32;
    loop {
        if context.stopping() {
            context.lock().set_phase(Phase::Stopped, None);
            return;
        }
        context.lock().set_phase(Phase::Starting, None);
        let spec = match launcher() {
            Ok(spec) => spec,
            Err(err) => {
                let mut shared = context.lock();
                shared.record_error(format!("not started: {err}"));
                shared.set_phase(Phase::Failed, None);
                return;
            }
        };
        let started = Instant::now();
        let outcome = match spawn_child(&spec) {
            Ok(handle) => run_child(context, handle),
            Err(err) => RunOutcome::Failed(err),
        };
        let RunOutcome::Failed(reason) = outcome else {
            context.lock().set_phase(Phase::Stopped, None);
            return;
        };
        if started.elapsed() >= context.config.stable_after {
            failures = 0;
        }
        failures += 1;
        if !wait_before_restart(context, failures, reason) {
            return;
        }
    }
}

fn wait_before_restart(context: &Context, failures: u32, reason: String) -> bool {
    append_log(&context.log_path, &format!("[wells] {reason}"));
    let delay = restart_delay(failures, &context.config);
    {
        let mut shared = context.lock();
        shared.record_error(reason);
        match delay {
            Some(_) => {
                shared.runtime.restarts = failures;
                shared.set_phase(Phase::Backoff, None);
            }
            None => {
                let limit = context.config.max_restarts;
                shared.record_error(format!(
                    "gave up after {limit} restarts; fix the extension or approve it again"
                ));
                shared.set_phase(Phase::Failed, None);
                return false;
            }
        }
    }
    let deadline = Instant::now() + delay.unwrap_or_default();
    while Instant::now() < deadline {
        if context.stopping() {
            context.lock().set_phase(Phase::Stopped, None);
            return false;
        }
        thread::sleep(TICK);
    }
    true
}

struct RunState {
    limiter: RateLimiter,
    last_inbound: Instant,
    next_ping: Instant,
    seq: u64,
    dropped_this_run: u64,
}

fn start_run(context: &Context, handle: &ChildHandle) -> RunState {
    let sender = handle.sender();
    let _ = send_line(&sender, encode_outbound(&context.hello));
    let mut shared = context.lock();
    for line in shared.states.values() {
        let _ = send_line(&sender, line.clone());
    }
    shared.outbox = Some(sender);
    shared.runtime.panels.clear();
    shared.set_phase(Phase::Running, Some(handle.pid()));
    let now = Instant::now();
    RunState {
        limiter: RateLimiter::new(
            context.config.rate_capacity,
            context.config.rate_per_second,
            now,
        ),
        last_inbound: now,
        next_ping: now + context.config.ping_interval,
        seq: 0,
        dropped_this_run: 0,
    }
}

fn run_child(context: &Context, mut handle: ChildHandle) -> RunOutcome {
    let mut state = start_run(context, &handle);
    let outcome = loop {
        if context.stopping() {
            let _ = send_line(&handle.sender(), encode_outbound(&Outbound::Shutdown));
            handle.terminate(context.config.shutdown_grace);
            break RunOutcome::Stopped;
        }
        drain(context, &handle, &mut state);
        if let Some(status) = handle.try_wait() {
            drain(context, &handle, &mut state);
            handle.terminate(Duration::ZERO);
            break RunOutcome::Failed(format!("extension exited ({status})"));
        }
        if let Some(reason) = check_health(context, &handle, &mut state) {
            handle.terminate(Duration::ZERO);
            break RunOutcome::Failed(reason);
        }
    };
    let mut shared = context.lock();
    shared.outbox = None;
    shared.touch();
    outcome
}

fn check_health(context: &Context, handle: &ChildHandle, state: &mut RunState) -> Option<String> {
    let now = Instant::now();
    if now >= state.next_ping {
        state.seq += 1;
        let _ = send_line(
            &handle.sender(),
            encode_outbound(&Outbound::Ping { seq: state.seq }),
        );
        state.next_ping = now + context.config.ping_interval;
    }
    let silent = now.saturating_duration_since(state.last_inbound);
    if silent > context.config.hang_timeout {
        return Some(format!(
            "extension did not answer for {}s and was stopped as hung",
            silent.as_secs()
        ));
    }
    let dropped = state.dropped_this_run + handle.dropped_inbound.load(Ordering::Relaxed);
    if dropped > context.config.flood_limit {
        return Some(format!(
            "extension sent too many invalid or excess messages ({dropped} dropped) and was stopped"
        ));
    }
    None
}

fn drain(context: &Context, handle: &ChildHandle, state: &mut RunState) {
    let first = match handle.inbound.recv_timeout(TICK) {
        Ok(event) => event,
        Err(RecvTimeoutError::Timeout) => return,
        Err(RecvTimeoutError::Disconnected) => {
            thread::sleep(TICK);
            return;
        }
    };
    let mut events = VecDeque::from([first]);
    while events.len() < MAX_EVENTS_PER_TICK {
        match handle.inbound.try_recv() {
            Ok(event) => events.push_back(event),
            Err(_) => break,
        }
    }
    for event in events {
        handle_event(context, state, event);
    }
}

fn handle_event(context: &Context, state: &mut RunState, event: ReaderEvent) {
    let now = Instant::now();
    state.last_inbound = now;
    let line = match event {
        ReaderEvent::Oversized => {
            return drop_message(context, state, "oversized message dropped".to_owned());
        }
        ReaderEvent::Line(line) => line,
    };
    if !state.limiter.allow(now) {
        return drop_message(context, state, String::new());
    }
    match parse_inbound(&line, &context.panels) {
        Ok(message) => apply_message(context, message),
        Err(err) => drop_message(context, state, format!("message dropped: {err}")),
    }
}

fn drop_message(context: &Context, state: &mut RunState, error: String) {
    state.dropped_this_run += 1;
    let mut shared = context.lock();
    shared.runtime.dropped_messages += 1;
    if error.is_empty() {
        shared.touch();
    } else {
        shared.record_error(error);
    }
}

fn apply_message(context: &Context, message: Inbound) {
    match message {
        Inbound::Panel(update) => {
            let mut shared = context.lock();
            shared.runtime.received_messages += 1;
            let content = PanelContent {
                title: update.title,
                message: update.message,
                items: update.items,
                updated_at_ms: now_ms(),
            };
            shared.runtime.panels.insert(update.panel, content);
            shared.touch();
        }
        Inbound::Log { level, message } => {
            append_log(&context.log_path, &format!("[{level}] {message}"));
            context.lock().runtime.received_messages += 1;
        }
        Inbound::Heartbeat | Inbound::Pong(_) => {
            context.lock().runtime.received_messages += 1;
        }
    }
}

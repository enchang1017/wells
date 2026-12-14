//! macOS native attention notifications, trigger filtering, and pluggable delivery backends.
//!
//! Subscribes to the daemon [`wells_protocol::DaemonEvent`] bus and alerts the user when a
//! background coding agent enters [`AgentState::Blocked`], [`AgentState::Error`], or (when
//! explicitly enabled) [`AgentState::Done`], while suppressing noise for actively attached
//! sessions, repeated updates within per-session cooldown windows, and test environments where
//! `WELLS_DISABLE_NOTIFICATIONS` is set.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use wells_protocol::{AgentState, DaemonEvent, SessionId};

use crate::session::SessionManager;

/// Environment variable disabling all notification delivery when set to `"1"`, `"true"`, or `"yes"`.
pub const ENV_WELLS_DISABLE_NOTIFICATIONS: &str = "WELLS_DISABLE_NOTIFICATIONS";

/// Environment variable enabling notifications on [`AgentState::Done`] transitions.
pub const ENV_WELLS_NOTIFY_ON_DONE: &str = "WELLS_NOTIFY_ON_DONE";

/// Environment variable overriding per-session notification cooldown in milliseconds.
pub const ENV_WELLS_NOTIFY_COOLDOWN_MS: &str = "WELLS_NOTIFY_COOLDOWN_MS";

/// Default per-session cooldown duration preventing notification storms.
pub const DEFAULT_NOTIFICATION_COOLDOWN: Duration = Duration::from_secs(5);

const OSASCRIPT_PATH: &str = "/usr/bin/osascript";

/// Structured notification ready for delivery to macOS Notification Center or a mock sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    /// Target session identifier.
    pub session_id: SessionId,
    /// Optional human-readable session name.
    pub session_name: Option<String>,
    /// Notification title (e.g., `"wells: worker-1"`).
    pub title: String,
    /// Notification subtitle (e.g., `"claude · blocked"` or `"blocked"`).
    pub subtitle: String,
    /// Notification body text.
    pub body: String,
    /// Semantic agent state that triggered this notification.
    pub state: AgentState,
}

/// Configuration controlling when and how attention notifications fire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationConfig {
    /// Master switch; `false` suppresses all notifications.
    pub enabled: bool,
    /// When `true`, transitions into [`AgentState::Done`] also trigger notifications.
    pub notify_on_done: bool,
    /// Minimum duration between notifications for the same session.
    pub cooldown: Duration,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            notify_on_done: false,
            cooldown: DEFAULT_NOTIFICATION_COOLDOWN,
        }
    }
}

impl NotificationConfig {
    /// Loads [`NotificationConfig`] from the current process environment.
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Parses [`NotificationConfig`] purely from an explicit environment variable map.
    pub fn from_env_map<S: std::hash::BuildHasher>(env: &HashMap<String, String, S>) -> Self {
        Self::from_lookup(|key| env.get(key).cloned())
    }

    fn from_lookup(mut lookup: impl FnMut(&str) -> Option<String>) -> Self {
        let disabled = lookup(ENV_WELLS_DISABLE_NOTIFICATIONS)
            .as_deref()
            .is_some_and(parse_env_bool);
        let notify_on_done = lookup(ENV_WELLS_NOTIFY_ON_DONE)
            .as_deref()
            .is_some_and(parse_env_bool);
        let cooldown = lookup(ENV_WELLS_NOTIFY_COOLDOWN_MS)
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_NOTIFICATION_COOLDOWN);

        Self {
            enabled: !disabled,
            notify_on_done,
            cooldown,
        }
    }
}

fn parse_env_bool(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Pluggable notification delivery backend.
pub trait Notifier: Send + Sync {
    /// Delivers a notification without blocking the caller's async runtime.
    fn notify(&self, payload: &NotificationPayload);
}

/// Escapes an arbitrary UTF-8 string for safe inclusion inside an AppleScript double-quoted literal.
///
/// Escapes backslashes, double quotes, newlines, carriage returns, and tabs while stripping
/// other control characters (including NUL bytes) so untrusted agent messages can never break
/// AppleScript syntax or inject commands.
pub fn escape_applescript_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Formats a complete single-line AppleScript `display notification` command with all fields safely escaped.
pub fn format_osascript_command(payload: &NotificationPayload) -> String {
    let body = escape_applescript_string(&payload.body);
    let title = escape_applescript_string(&payload.title);
    let subtitle = escape_applescript_string(&payload.subtitle);
    format!("display notification \"{body}\" with title \"{title}\" subtitle \"{subtitle}\"")
}

/// Native macOS notification backend invoking `/usr/bin/osascript` asynchronously.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsNotifier;

impl Notifier for MacOsNotifier {
    fn notify(&self, payload: &NotificationPayload) {
        let script = format_osascript_command(payload);

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut cmd = tokio::process::Command::new(OSASCRIPT_PATH);
                cmd.arg("-e")
                    .arg(&script)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                if let Ok(mut child) = cmd.spawn() {
                    let _ = child.wait().await;
                }
            });
        } else {
            let _ = std::thread::Builder::new()
                .name("wells-osascript-notify".to_owned())
                .spawn(move || {
                    let _ = std::process::Command::new(OSASCRIPT_PATH)
                        .arg("-e")
                        .arg(&script)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                });
        }
    }
}

/// Thread-safe in-memory [`Notifier`] recording delivered notifications for unit and integration tests.
#[derive(Debug, Default, Clone)]
pub struct MockNotifier {
    delivered: Arc<Mutex<Vec<NotificationPayload>>>,
}

impl MockNotifier {
    /// Creates an empty [`MockNotifier`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cloned snapshot of all delivered notifications in arrival order.
    pub fn notifications(&self) -> Vec<NotificationPayload> {
        self.delivered
            .lock()
            .expect("MockNotifier mutex poisoned")
            .clone()
    }

    /// Returns the total number of notifications recorded so far.
    pub fn len(&self) -> usize {
        self.delivered
            .lock()
            .expect("MockNotifier mutex poisoned")
            .len()
    }

    /// Returns `true` if no notifications have been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clears all recorded notifications.
    pub fn clear(&self) {
        self.delivered
            .lock()
            .expect("MockNotifier mutex poisoned")
            .clear();
    }
}

impl Notifier for MockNotifier {
    fn notify(&self, payload: &NotificationPayload) {
        self.delivered
            .lock()
            .expect("MockNotifier mutex poisoned")
            .push(payload.clone());
    }
}

/// Pure, clock-injectable decision engine deciding whether a [`DaemonEvent`] warrants a notification.
#[derive(Debug, Clone)]
pub struct NotificationFilter {
    config: NotificationConfig,
    last_notified: HashMap<SessionId, Instant>,
}

impl NotificationFilter {
    /// Creates a new [`NotificationFilter`] with the given configuration.
    pub fn new(config: NotificationConfig) -> Self {
        Self {
            config,
            last_notified: HashMap::new(),
        }
    }

    /// Returns the active [`NotificationConfig`].
    pub fn config(&self) -> &NotificationConfig {
        &self.config
    }

    /// Evaluates a daemon event against config rules, active attach count, and per-session cooldown.
    ///
    /// Returns `Some(NotificationPayload)` when a notification should be emitted, or `None` when
    /// the event is ignored or suppressed.
    pub fn evaluate(
        &mut self,
        event: &DaemonEvent,
        attached_client_count: usize,
        now: Instant,
    ) -> Option<NotificationPayload> {
        if let DaemonEvent::SessionRemoved { session_id, .. } = event {
            self.last_notified.remove(session_id);
            return None;
        }

        if !self.config.enabled {
            return None;
        }

        let DaemonEvent::SessionStatusChanged {
            session_id,
            name,
            current,
            ..
        } = event
        else {
            return None;
        };

        let should_notify_state = match current.state {
            AgentState::Blocked | AgentState::Error => true,
            AgentState::Done => self.config.notify_on_done,
            AgentState::Idle | AgentState::Working => false,
        };
        if !should_notify_state {
            return None;
        }

        if attached_client_count > 0 {
            return None;
        }

        if let Some(&last) = self.last_notified.get(session_id)
            && now.saturating_duration_since(last) < self.config.cooldown
        {
            return None;
        }

        self.last_notified.insert(session_id.clone(), now);

        let label = name.as_deref().unwrap_or(session_id.as_str());
        let title = format!("wells: {label}");
        let subtitle = match current
            .app
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            Some(app) => format!("{app} · {}", current.state),
            None => current.state.to_string(),
        };
        let body = match current
            .message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            Some(msg) => msg.to_owned(),
            None => default_body_for_state(current.state).to_owned(),
        };

        Some(NotificationPayload {
            session_id: session_id.clone(),
            session_name: name.clone(),
            title,
            subtitle,
            body,
            state: current.state,
        })
    }
}

fn default_body_for_state(state: AgentState) -> &'static str {
    match state {
        AgentState::Blocked => "Needs your attention",
        AgentState::Error => "Encountered an error",
        AgentState::Done => "Finished",
        AgentState::Working => "Working",
        AgentState::Idle => "Idle",
    }
}

/// Coordinates daemon event subscription, notification filtering, and backend delivery.
#[derive(Clone)]
pub struct NotificationDispatcher {
    config: NotificationConfig,
    notifier: Arc<dyn Notifier>,
}

impl NotificationDispatcher {
    /// Creates a dispatcher using explicit configuration and a pluggable [`Notifier`].
    pub fn new(config: NotificationConfig, notifier: Arc<dyn Notifier>) -> Self {
        Self { config, notifier }
    }

    /// Creates the default macOS dispatcher configured from process environment variables.
    pub fn from_env() -> Self {
        Self::new(NotificationConfig::from_env(), Arc::new(MacOsNotifier))
    }

    /// Returns the active [`NotificationConfig`].
    pub fn config(&self) -> &NotificationConfig {
        &self.config
    }

    /// Spawns the background listener task subscribed to `sessions` events until `shutdown_rx` fires.
    pub fn spawn(
        &self,
        sessions: Arc<SessionManager>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        spawn_notification_listener(
            sessions,
            self.config.clone(),
            Arc::clone(&self.notifier),
            shutdown_rx,
        )
    }
}

/// Spawns a background Tokio task subscribing to [`SessionManager::subscribe_events`],
/// filtering events through [`NotificationFilter`], and invoking `notifier`.
///
/// Subscribes synchronously before spawning so events emitted immediately afterward are never
/// missed, and terminates cleanly when `shutdown_rx` becomes `true` or the event bus closes.
pub fn spawn_notification_listener(
    sessions: Arc<SessionManager>,
    config: NotificationConfig,
    notifier: Arc<dyn Notifier>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let mut events_rx = sessions.subscribe_events();
    let mut filter = NotificationFilter::new(config);

    tokio::spawn(async move {
        if *shutdown_rx.borrow() {
            return;
        }

        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                recv = events_rx.recv() => {
                    match recv {
                        Ok(event) => {
                            let attached = sessions.attached_client_count_by_id(event.session_id());
                            if let Some(payload) = filter.evaluate(&event, attached, Instant::now()) {
                                notifier.notify(&payload);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            // Resume consuming newer events after a broadcast ring-buffer lag.
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionInfo};

    fn status_event(
        session_id: &str,
        name: Option<&str>,
        prev: AgentState,
        curr: AgentState,
        app: Option<&str>,
        message: Option<&str>,
    ) -> DaemonEvent {
        DaemonEvent::SessionStatusChanged {
            session_id: SessionId::new(session_id),
            name: name.map(str::to_owned),
            previous: AgentStatus {
                state: prev,
                app: app.map(str::to_owned),
                message: None,
                updated_at_ms: 100,
                attention: None,
            },
            current: AgentStatus {
                state: curr,
                app: app.map(str::to_owned),
                message: message.map(str::to_owned),
                updated_at_ms: 200,
                attention: None,
            },
            timestamp_ms: 200,
        }
    }

    #[test]
    fn config_from_env_map_defaults_and_overrides() {
        let empty = HashMap::new();
        let cfg = NotificationConfig::from_env_map(&empty);
        assert!(cfg.enabled);
        assert!(!cfg.notify_on_done);
        assert_eq!(cfg.cooldown, Duration::from_secs(5));

        for truthy in ["1", "true", "TRUE", "Yes", "  yes  "] {
            let mut map = HashMap::new();
            map.insert(
                ENV_WELLS_DISABLE_NOTIFICATIONS.to_owned(),
                truthy.to_owned(),
            );
            map.insert(ENV_WELLS_NOTIFY_ON_DONE.to_owned(), truthy.to_owned());
            let parsed = NotificationConfig::from_env_map(&map);
            assert!(!parsed.enabled, "truthy={truthy:?} must disable");
            assert!(parsed.notify_on_done, "truthy={truthy:?} must enable done");
        }

        for falsy in ["", "0", "false", "no", "off", "invalid"] {
            let mut map = HashMap::new();
            map.insert(ENV_WELLS_DISABLE_NOTIFICATIONS.to_owned(), falsy.to_owned());
            map.insert(ENV_WELLS_NOTIFY_ON_DONE.to_owned(), falsy.to_owned());
            let parsed = NotificationConfig::from_env_map(&map);
            assert!(parsed.enabled, "falsy={falsy:?} must stay enabled");
            assert!(
                !parsed.notify_on_done,
                "falsy={falsy:?} must keep notify_on_done=false"
            );
        }

        let mut custom = HashMap::new();
        custom.insert(ENV_WELLS_NOTIFY_COOLDOWN_MS.to_owned(), "750".to_owned());
        let parsed = NotificationConfig::from_env_map(&custom);
        assert_eq!(parsed.cooldown, Duration::from_millis(750));

        // Zero cooldown is valid; unparseable falls back to default 5s.
        custom.insert(ENV_WELLS_NOTIFY_COOLDOWN_MS.to_owned(), "0".to_owned());
        assert_eq!(
            NotificationConfig::from_env_map(&custom).cooldown,
            Duration::ZERO
        );
        custom.insert(
            ENV_WELLS_NOTIFY_COOLDOWN_MS.to_owned(),
            "not-a-number".to_owned(),
        );
        assert_eq!(
            NotificationConfig::from_env_map(&custom).cooldown,
            DEFAULT_NOTIFICATION_COOLDOWN
        );
    }

    #[test]
    fn filter_transitions_and_notify_on_done_behavior() {
        let t0 = Instant::now();
        let mut filter = NotificationFilter::new(NotificationConfig {
            enabled: true,
            notify_on_done: false,
            cooldown: Duration::from_secs(5),
        });

        // Non-status events are ignored.
        let spawned = DaemonEvent::SessionSpawned {
            session: SessionInfo {
                id: SessionId::new("s-1"),
                address: Some("t1".into()),
                name: Some("worker-1".into()),
                labels: std::collections::BTreeMap::new(),
                command: vec!["zsh".into()],
                cwd: "/tmp".into(),
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                created_at_ms: 100,
                process: ProcessState::Running { pid: 10 },
                status: AgentStatus::default(),
                meta: wells_protocol::SessionMeta::default(),
            },
            timestamp_ms: 100,
        };
        assert!(filter.evaluate(&spawned, 0, t0).is_none());

        // idle -> working is ignored.
        let working = status_event(
            "s-1",
            Some("worker-1"),
            AgentState::Idle,
            AgentState::Working,
            Some("claude"),
            Some("Editing"),
        );
        assert!(filter.evaluate(&working, 0, t0).is_none());

        // working -> done is ignored when notify_on_done=false.
        let done = status_event(
            "s-1",
            Some("worker-1"),
            AgentState::Working,
            AgentState::Done,
            Some("claude"),
            Some("Completed"),
        );
        assert!(filter.evaluate(&done, 0, t0).is_none());

        // working -> blocked fires with expected title/subtitle/body.
        let blocked = status_event(
            "s-1",
            Some("worker-1"),
            AgentState::Working,
            AgentState::Blocked,
            Some("claude"),
            Some("Approve tool call?"),
        );
        let payload = filter
            .evaluate(&blocked, 0, t0)
            .expect("blocked must trigger notification");
        assert_eq!(payload.session_id, SessionId::new("s-1"));
        assert_eq!(payload.session_name.as_deref(), Some("worker-1"));
        assert_eq!(payload.title, "wells: worker-1");
        assert_eq!(payload.subtitle, "claude · blocked");
        assert_eq!(payload.body, "Approve tool call?");
        assert_eq!(payload.state, AgentState::Blocked);

        // working -> error on unnamed session without app/message uses clean fallbacks.
        let error = status_event(
            "s-2",
            None,
            AgentState::Working,
            AgentState::Error,
            None,
            None,
        );
        let err_payload = filter
            .evaluate(&error, 0, t0)
            .expect("error must trigger notification");
        assert_eq!(err_payload.title, "wells: s-2");
        assert_eq!(err_payload.subtitle, "error");
        assert_eq!(err_payload.body, "Encountered an error");
        assert_eq!(err_payload.state, AgentState::Error);

        // working -> done fires when notify_on_done=true.
        let mut done_filter = NotificationFilter::new(NotificationConfig {
            enabled: true,
            notify_on_done: true,
            cooldown: Duration::from_secs(5),
        });
        let done_no_msg = status_event(
            "s-3",
            Some("build"),
            AgentState::Working,
            AgentState::Done,
            Some("codex"),
            None,
        );
        let done_payload = done_filter
            .evaluate(&done_no_msg, 0, t0)
            .expect("done must trigger when notify_on_done=true");
        assert_eq!(done_payload.title, "wells: build");
        assert_eq!(done_payload.subtitle, "codex · done");
        assert_eq!(done_payload.body, "Finished");
        assert_eq!(done_payload.state, AgentState::Done);
    }

    #[test]
    fn filter_suppresses_attached_clients_without_poisoning_cooldown() {
        let t0 = Instant::now();
        let mut filter = NotificationFilter::new(NotificationConfig {
            enabled: true,
            notify_on_done: false,
            cooldown: Duration::from_secs(5),
        });

        let blocked = status_event(
            "s-1",
            Some("agent"),
            AgentState::Working,
            AgentState::Blocked,
            Some("claude"),
            Some("Need input"),
        );

        // Suppressed while attached (attached_client_count > 0).
        assert!(filter.evaluate(&blocked, 1, t0).is_none());
        assert!(
            filter
                .evaluate(&blocked, 3, t0 + Duration::from_millis(10))
                .is_none()
        );

        // Immediately after detach, notification fires (suppression did not start cooldown).
        let payload = filter
            .evaluate(&blocked, 0, t0 + Duration::from_millis(20))
            .expect("must fire once detached");
        assert_eq!(payload.body, "Need input");
    }

    #[test]
    fn filter_cooldown_deduplication_is_per_session_and_resets_on_remove() {
        let t0 = Instant::now();
        let mut filter = NotificationFilter::new(NotificationConfig {
            enabled: true,
            notify_on_done: false,
            cooldown: Duration::from_secs(5),
        });

        let s1_blocked = status_event(
            "s-1",
            Some("agent-1"),
            AgentState::Working,
            AgentState::Blocked,
            Some("claude"),
            Some("First prompt"),
        );
        let s1_blocked_again = status_event(
            "s-1",
            Some("agent-1"),
            AgentState::Blocked,
            AgentState::Blocked,
            Some("claude"),
            Some("Second prompt"),
        );
        let s2_blocked = status_event(
            "s-2",
            Some("agent-2"),
            AgentState::Working,
            AgentState::Blocked,
            Some("codex"),
            Some("Other session"),
        );

        // First blocked fires for s-1.
        assert!(filter.evaluate(&s1_blocked, 0, t0).is_some());

        // Within cooldown window (< 5s), repeated blocked for s-1 is suppressed.
        assert!(
            filter
                .evaluate(&s1_blocked_again, 0, t0 + Duration::from_millis(100))
                .is_none()
        );
        assert!(
            filter
                .evaluate(&s1_blocked_again, 0, t0 + Duration::from_millis(4_999))
                .is_none()
        );

        // Independent session s-2 is unaffected by s-1's cooldown.
        let s2_payload = filter
            .evaluate(&s2_blocked, 0, t0 + Duration::from_millis(100))
            .expect("independent session must not be throttled");
        assert_eq!(s2_payload.title, "wells: agent-2");

        // Once cooldown elapses (>= 5s), s-1 fires again.
        let s1_after = filter
            .evaluate(&s1_blocked_again, 0, t0 + Duration::from_secs(5))
            .expect("must fire after cooldown elapses");
        assert_eq!(s1_after.body, "Second prompt");

        // SessionRemoved cleans up cooldown state for that session.
        let removed = DaemonEvent::SessionRemoved {
            session_id: SessionId::new("s-1"),
            name: Some("agent-1".into()),
            timestamp_ms: 300,
        };
        assert!(
            filter
                .evaluate(&removed, 0, t0 + Duration::from_secs(6))
                .is_none()
        );
        assert!(
            filter
                .evaluate(&s1_blocked, 0, t0 + Duration::from_secs(6))
                .is_some()
        );
    }

    #[test]
    fn filter_disabled_config_suppresses_everything() {
        let t0 = Instant::now();
        let mut filter = NotificationFilter::new(NotificationConfig {
            enabled: false,
            notify_on_done: true,
            cooldown: Duration::ZERO,
        });

        for state in [
            AgentState::Idle,
            AgentState::Working,
            AgentState::Blocked,
            AgentState::Done,
            AgentState::Error,
        ] {
            let ev = status_event(
                "s-1",
                Some("w"),
                AgentState::Working,
                state,
                None,
                Some("hi"),
            );
            assert!(
                filter.evaluate(&ev, 0, t0).is_none(),
                "disabled config must suppress {state:?}"
            );
        }
    }

    #[test]
    fn format_osascript_command_escapes_quotes_backslashes_control_chars_and_unicode() {
        let payload = NotificationPayload {
            session_id: SessionId::new("s-01"),
            session_name: Some("agent \"alpha\" \\ test".into()),
            title: "wells: agent \"alpha\" \\ test".into(),
            subtitle: "claude · blocked".into(),
            body:
                "Approve $(rm -rf /) & `whoami`\nLine 2\t\"quoted\" \\ path\r\0\x1b[31m 需要確認 🚀"
                    .into(),
            state: AgentState::Blocked,
        };

        let script = format_osascript_command(&payload);

        // Must be strictly single-line with zero raw newlines, NULs, or ESC bytes.
        assert!(!script.contains('\n'));
        assert!(!script.contains('\r'));
        assert!(!script.contains('\0'));
        assert!(!script.contains('\x1b'));

        // Exact expected AppleScript literal escaping.
        assert_eq!(
            script,
            concat!(
                "display notification ",
                "\"Approve $(rm -rf /) & `whoami`\\nLine 2\\t\\\"quoted\\\" \\\\ path\\r[31m 需要確認 🚀\" ",
                "with title \"wells: agent \\\"alpha\\\" \\\\ test\" ",
                "subtitle \"claude · blocked\""
            )
        );
    }

    #[test]
    fn mock_notifier_records_and_clears_payloads() {
        let mock = MockNotifier::new();
        assert!(mock.is_empty());

        let payload = NotificationPayload {
            session_id: SessionId::new("s-1"),
            session_name: Some("w1".into()),
            title: "wells: w1".into(),
            subtitle: "blocked".into(),
            body: "Needs your attention".into(),
            state: AgentState::Blocked,
        };
        mock.notify(&payload);
        assert_eq!(mock.len(), 1);
        assert!(!mock.is_empty());
        assert_eq!(mock.notifications(), vec![payload]);

        mock.clear();
        assert!(mock.is_empty());
    }

    #[tokio::test]
    async fn notification_listener_dispatches_and_suppresses_attached_sessions_in_process() {
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        use wells_protocol::{SessionAttachParams, SessionReportParams, SessionSpawnParams};

        let sessions = Arc::new(SessionManager::new(PathBuf::from("/tmp/wells-unit.sock")));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let notifier = Arc::new(MockNotifier::new());
        let dispatcher = NotificationDispatcher::new(
            NotificationConfig {
                enabled: true,
                notify_on_done: false,
                cooldown: Duration::from_millis(120),
            },
            notifier.clone(),
        );
        let handle = dispatcher.spawn(Arc::clone(&sessions), shutdown_rx);

        let spawned = sessions
            .spawn(SessionSpawnParams {
                name: Some("unit-worker".into()),
                command: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
                cwd: Some("/tmp".into()),
                env: BTreeMap::new(),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            })
            .expect("spawn session");

        // working -> ignored, blocked -> delivered.
        sessions
            .report(SessionReportParams {
                target: "unit-worker".into(),
                state: AgentState::Working,
                app: Some("claude".into()),
                message: Some("Working".into()),
                ..Default::default()
            })
            .expect("report working");
        sessions
            .report(SessionReportParams {
                target: "unit-worker".into(),
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Need approval".into()),
                ..Default::default()
            })
            .expect("report blocked");

        let deadline = Instant::now() + Duration::from_secs(2);
        while notifier.is_empty() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for first notification"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(notifier.notifications()[0].title, "wells: unit-worker");
        assert_eq!(notifier.notifications()[0].subtitle, "claude · blocked");
        assert_eq!(notifier.notifications()[0].body, "Need approval");

        // Attach suppresses subsequent blocked after cooldown.
        let attach = sessions
            .attach(SessionAttachParams {
                target: "unit-worker".into(),
                cols: 80,
                rows: 24,
            })
            .expect("attach session");
        assert_eq!(sessions.attached_client_count_by_id(&spawned.session.id), 1);

        tokio::time::sleep(Duration::from_millis(150)).await;
        sessions
            .report(SessionReportParams {
                target: "unit-worker".into(),
                state: AgentState::Blocked,
                app: None,
                message: Some("Hidden while attached".into()),
                ..Default::default()
            })
            .expect("report blocked while attached");
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(notifier.len(), 1);

        // Detach restores delivery.
        drop(attach);
        assert_eq!(sessions.attached_client_count_by_id(&spawned.session.id), 0);

        sessions
            .report(SessionReportParams {
                target: "unit-worker".into(),
                state: AgentState::Error,
                app: None,
                message: Some("Recovered after detach".into()),
                ..Default::default()
            })
            .expect("report error after detach");

        let deadline = Instant::now() + Duration::from_secs(2);
        while notifier.len() < 2 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for second notification"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(notifier.notifications()[1].state, AgentState::Error);
        assert_eq!(notifier.notifications()[1].body, "Recovered after detach");

        // Clean shutdown of listener and spawned PTY session.
        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("listener exits promptly on shutdown")
            .expect("listener task join");
        sessions
            .shutdown_all(true)
            .await
            .expect("shutdown sessions");
    }
}

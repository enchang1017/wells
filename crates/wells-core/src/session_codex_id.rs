use std::sync::Arc;
use std::time::Duration;

use wells_protocol::{AgentKind, DaemonEvent, SessionMeta};

use super::{SessionEntry, SessionManager, current_unix_ms};
use crate::codex_rollout::live_rollout_id;
use crate::proc_open_files::group_open_files;

pub const ENV_CODEX_ID_SWEEP_MS: &str = "WELLS_CODEX_ID_SWEEP_MS";
pub const DEFAULT_CODEX_ID_SWEEP_MS: u64 = 3_000;
const MIN_CODEX_ID_SWEEP_MS: u64 = 50;

#[must_use]
pub fn parse_codex_id_sweep(raw: Option<&str>) -> Option<Duration> {
    let ms = match raw.map(str::trim).filter(|raw| !raw.is_empty()) {
        None => DEFAULT_CODEX_ID_SWEEP_MS,
        Some(raw) => raw.parse::<u64>().unwrap_or(DEFAULT_CODEX_ID_SWEEP_MS),
    };
    (ms > 0).then(|| Duration::from_millis(ms.max(MIN_CODEX_ID_SWEEP_MS)))
}

#[must_use]
pub fn codex_id_sweep_from_env() -> Option<Duration> {
    parse_codex_id_sweep(std::env::var(ENV_CODEX_ID_SWEEP_MS).ok().as_deref())
}

impl SessionEntry {
    fn is_running_codex(&self) -> bool {
        let guard = self.state.lock().expect("session state mutex poisoned");
        let kind = guard
            .meta
            .agent_kind
            .clone()
            .unwrap_or_else(|| crate::adapters::detect_from_command(&self.command));
        guard.process.is_running() && kind == AgentKind::Codex
    }

    fn replace_session_hash(&self, hash: String) -> Option<SessionMeta> {
        let mut guard = self.state.lock().expect("session state mutex poisoned");
        if guard.meta.agent_session_hash.as_deref() == Some(hash.as_str()) {
            return None;
        }
        guard.meta.agent_session_hash = Some(hash);
        Some(guard.meta.clone())
    }
}

impl SessionManager {
    fn refresh_codex_id(&self, entry: &SessionEntry) -> bool {
        if !entry.is_running_codex() {
            return false;
        }
        let Some(hash) = live_rollout_id(&group_open_files(entry.pgid)) else {
            return false;
        };
        let Some(meta) = entry.replace_session_hash(hash) else {
            return false;
        };
        self.emit_event(DaemonEvent::SessionMetaUpdated {
            session_id: entry.id.clone(),
            name: entry.name.clone(),
            meta,
            labels: None,
            timestamp_ms: current_unix_ms(),
        });
        true
    }

    pub fn sweep_codex_session_ids(&self) -> usize {
        let entries: Vec<Arc<SessionEntry>> = {
            let guard = self.sessions.lock().expect("sessions mutex poisoned");
            guard.values().cloned().collect()
        };
        entries
            .iter()
            .filter(|entry| self.refresh_codex_id(entry))
            .count()
    }
}

pub fn spawn_codex_id_sweep_task(
    sessions: Arc<SessionManager>,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let manager = Arc::clone(&sessions);
            let _ = tokio::task::spawn_blocking(move || manager.sweep_codex_session_ids()).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_interval_defaults_disables_and_clamps() {
        let default = Some(Duration::from_millis(DEFAULT_CODEX_ID_SWEEP_MS));
        assert_eq!(parse_codex_id_sweep(None), default);
        assert_eq!(parse_codex_id_sweep(Some("  ")), default);
        assert_eq!(parse_codex_id_sweep(Some("0")), None);
        assert_eq!(parse_codex_id_sweep(Some("nope")), default);
        assert_eq!(parse_codex_id_sweep(Some("-5")), default);
        assert_eq!(
            parse_codex_id_sweep(Some("1")),
            Some(Duration::from_millis(MIN_CODEX_ID_SWEEP_MS))
        );
        assert_eq!(
            parse_codex_id_sweep(Some(" 250 ")),
            Some(Duration::from_millis(250))
        );
    }
}

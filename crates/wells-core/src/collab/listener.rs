use std::sync::Arc;

use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use wells_protocol::collab::{CollabEventPayload, MessageState, StatusEventState};
use wells_protocol::{AgentState, AgentStatus, DaemonEvent, SessionId, SessionInfo};

use super::events::EventDraft;
use super::messages::{Advance, INTERRUPTED_REASON};
use super::{CollabService, OwnedTarget, now_ms};
use crate::supervision::{
    MAX_PARENT_NOTIFY_REASON_CHARS, ParentNotificationKind, extract_process_exit,
    parent_notification_for_status_change, parent_notification_idempotency_key,
    sanitize_single_line,
};

const LOST_SESSION_REASON: &str = "the session ended while the daemon was not watching it";

pub fn spawn_collab_listener(
    service: Arc<CollabService>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let mut events = service.sessions.subscribe_events();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                received = events.recv() => match received {
                    Ok(event) => service.observe(&event),
                    Err(broadcast::error::RecvError::Lagged(_)) => service.reconcile_all(),
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

impl CollabService {
    pub fn recover_after_restart(&self) {
        for (id, target, msg_id) in self.unsettled_messages() {
            let change = Advance::to(MessageState::TimedOut).because(INTERRUPTED_REASON);
            if let Err(err) = self.advance(&id, &target, &msg_id, change, true) {
                eprintln!("wells: cannot settle message {msg_id}: {}", err.message);
            }
        }
        self.reconcile_all();
    }

    fn unsettled_messages(&self) -> Vec<(String, OwnedTarget, String)> {
        let store = self.store();
        store
            .iter()
            .flat_map(|found| found.tasks.values())
            .flat_map(|task| {
                task.messages.iter().filter(|m| m.is_unsettled()).map(|m| {
                    let target = OwnedTarget {
                        task_id: task.task_id.clone(),
                        session_id: task.session_id.clone(),
                        is_task_session: true,
                    };
                    (task.owner.clone(), target, m.info.msg_id.clone())
                })
            })
            .collect()
    }

    pub(super) fn observe(&self, event: &DaemonEvent) {
        let (session_id, kind, timestamp_ms) = match event {
            DaemonEvent::SessionExited {
                session_id,
                exit_code,
                signal,
                timestamp_ms,
                ..
            } => (
                session_id,
                ParentNotificationKind::ChildExited {
                    exit_code: *exit_code,
                    signal: signal.clone(),
                },
                *timestamp_ms,
            ),
            DaemonEvent::SessionStatusChanged {
                session_id,
                previous,
                current,
                timestamp_ms,
                ..
            } => {
                let Some(kind) =
                    parent_notification_for_status_change(previous, current, *timestamp_ms)
                else {
                    return;
                };
                (session_id, kind, *timestamp_ms)
            }
            _ => return,
        };
        for (id, task_id) in self.tasks_running_in(session_id) {
            self.record_status(&id, &task_id, session_id, &kind, timestamp_ms, None);
        }
    }

    fn tasks_running_in(&self, session_id: &SessionId) -> Vec<(String, String)> {
        self.store()
            .iter()
            .flat_map(|found| found.open_tasks())
            .filter(|task| task.session_id == *session_id)
            .map(|task| (task.owner.clone(), task.task_id.clone()))
            .collect()
    }

    pub(super) fn reconcile_all(&self) {
        let open: Vec<(String, String)> = self
            .store()
            .iter()
            .flat_map(|found| found.open_tasks())
            .map(|task| (task.owner.clone(), task.task_id.clone()))
            .collect();
        for (id, task_id) in open {
            self.reconcile_task(&id, &task_id);
        }
    }

    pub(super) fn reconcile_task(&self, id: &str, task_id: &str) {
        let Some(session_id) = self
            .store()
            .get(id)
            .and_then(|found| found.tasks.get(task_id))
            .map(|task| task.session_id.clone())
        else {
            return;
        };
        let session = self
            .sessions
            .get(session_id.as_str())
            .ok()
            .map(|found| found.session)
            .filter(|info| info.id == session_id);
        let now = now_ms();
        let (kind, note) = match &session {
            Some(info) => (current_kind(info, now), None),
            None => (
                Some(ParentNotificationKind::ChildExited {
                    exit_code: None,
                    signal: None,
                }),
                Some(LOST_SESSION_REASON),
            ),
        };
        if let Some(kind) = kind {
            self.record_status(id, task_id, &session_id, &kind, now, note);
        }
    }

    fn record_status(
        &self,
        id: &str,
        task_id: &str,
        session_id: &SessionId,
        kind: &ParentNotificationKind,
        timestamp_ms: u64,
        note: Option<&str>,
    ) {
        let key = parent_notification_idempotency_key(session_id, kind, timestamp_ms);
        let mut store = self.store();
        let Some(found) = store.get_mut(id) else {
            return;
        };
        let Some(task) = found
            .open_tasks()
            .find(|task| task.task_id == task_id && !task.status_keys.contains(&key))
            .cloned()
        else {
            return;
        };
        let (state, payload) = status_payload(kind, note);
        let draft = EventDraft {
            task_id: Some(task_id.to_owned()),
            session_id: Some(session_id.clone()),
            payload,
        };
        let recorded = found
            .append(draft, now_ms())
            .and_then(|_| found.save_task(task.with_status(state, key)));
        if let Err(err) = recorded {
            eprintln!("wells: cannot record the status of task {task_id}: {err}");
        }
    }
}

fn current_kind(info: &SessionInfo, now: u64) -> Option<ParentNotificationKind> {
    if info.process.is_exited() {
        let (exit_code, signal) = extract_process_exit(&info.process);
        return Some(ParentNotificationKind::ChildExited { exit_code, signal });
    }
    let idle = AgentStatus {
        state: AgentState::Idle,
        ..AgentStatus::default()
    };
    parent_notification_for_status_change(&idle, &info.status, now)
}

fn status_payload(
    kind: &ParentNotificationKind,
    note: Option<&str>,
) -> (StatusEventState, CollabEventPayload) {
    let (state, message, exit_code, signal) = match kind {
        ParentNotificationKind::ChildExited { exit_code, signal } => (
            StatusEventState::Exited,
            note.map(str::to_owned),
            *exit_code,
            signal.clone(),
        ),
        ParentNotificationKind::ChildBlocked { message, .. } => {
            (StatusEventState::NeedsYou, message.clone(), None, None)
        }
        ParentNotificationKind::ChildFinished { state, message, .. } => {
            let state = if *state == AgentState::Error {
                StatusEventState::Error
            } else {
                StatusEventState::Done
            };
            (state, message.clone(), None, None)
        }
    };
    let message = message
        .map(|raw| sanitize_single_line(&raw, MAX_PARENT_NOTIFY_REASON_CHARS))
        .filter(|text| !text.is_empty());
    (
        state,
        CollabEventPayload::Status {
            state,
            message,
            exit_code,
            signal,
        },
    )
}

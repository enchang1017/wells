use std::sync::Arc;
use std::time::Instant;

use wells_protocol::{
    AgentState, DeliveryStatus, JsonRpcError, SessionSendParams, SessionSendResult,
};

use super::{SessionEntry, SessionManager, write_entry_pty_bytes};
use crate::delivery::{
    BLOCKED_REFUSED_REASON, DeliveryResolution, DraftWait, QueuedDelivery, draft_remaining_wait,
};
use crate::keys::encode_send_payload;
use crate::submit::{
    InputLineProbe, SubmitConfirmation, SubmitOutcome, SubmitTarget, SubmitTiming, submit_text,
};

impl SubmitTarget for SessionEntry {
    fn write_bytes(&self, bytes: &[u8]) -> Result<usize, JsonRpcError> {
        write_entry_pty_bytes(self, bytes, self.id.as_str())
    }

    fn probe(&self) -> InputLineProbe {
        let screen = self.screen.lock().expect("session screen mutex poisoned");
        let (previous_row, cursor_row) = screen.cursor_rows();
        InputLineProbe {
            bracketed_paste: screen.bracketed_paste(),
            previous_row,
            cursor_row,
        }
    }
}

pub(super) async fn submit_to_entry(
    entry: &SessionEntry,
    text: &str,
    submit: bool,
) -> Result<SubmitOutcome, JsonRpcError> {
    let _turn = entry.delivery.submit_lock.lock().await;
    if submit {
        return submit_text(entry, text, &SubmitTiming::default()).await;
    }
    let bytes_written = write_entry_pty_bytes(entry, text.as_bytes(), entry.id.as_str())?;
    Ok(SubmitOutcome {
        bytes_written,
        enter_attempts: 0,
        confirmation: SubmitConfirmation::NotRequested,
    })
}

pub(super) fn stuck_reason(entry: &SessionEntry, outcome: &SubmitOutcome) -> Option<String> {
    outcome
        .is_stuck()
        .then(|| outcome.stuck_message(entry.id.as_str()))
}

impl SessionManager {
    pub async fn send(&self, params: SessionSendParams) -> Result<SessionSendResult, JsonRpcError> {
        if params.text.is_none() && params.keys.is_empty() {
            return Err(JsonRpcError::invalid_params(
                "session.send requires at least `text` or `keys`",
            ));
        }
        let keys_payload = encode_send_payload(None, &params.keys, false)
            .map_err(|err| JsonRpcError::invalid_params(err.to_string()))?;

        let entry = self.lookup_entry_live(&params.target)?;
        if entry.is_exited() {
            return Err(JsonRpcError::session_already_exited(&params.target));
        }

        let mut bytes_written = 0;
        if let Some(text) = params.text.as_deref() {
            let outcome = submit_to_entry(&entry, text, !params.no_enter)
                .await
                .map_err(|err| map_exited(&entry, &params.target, err))?;
            if outcome.is_stuck() {
                return Err(JsonRpcError::timeout(outcome.stuck_message(&params.target)));
            }
            bytes_written += outcome.bytes_written;
        }
        if !keys_payload.is_empty() {
            bytes_written += write_entry_pty_bytes(&entry, &keys_payload, &params.target)?;
        }

        Ok(SessionSendResult {
            session_id: entry.id.clone(),
            bytes_written,
        })
    }
}

fn map_exited(entry: &SessionEntry, target: &str, err: JsonRpcError) -> JsonRpcError {
    if entry.is_exited() {
        JsonRpcError::session_already_exited(target)
    } else {
        err
    }
}

enum FlushStep {
    Send(QueuedDelivery),
    Wait(DraftWait),
    Finished,
}

pub(super) fn spawn_delivery_flusher(entry: Arc<SessionEntry>) {
    tokio::spawn(async move {
        loop {
            let notified = entry.delivery.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            match next_flush_step(&entry) {
                FlushStep::Finished => return,
                FlushStep::Send(item) => send_queued_item(&entry, item).await,
                FlushStep::Wait(DraftWait::QuietRemaining(dur)) => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = tokio::time::sleep(dur) => {}
                    }
                }
                FlushStep::Wait(DraftWait::InBracketedPaste) => notified.await,
                FlushStep::Wait(DraftWait::Ready) => {}
            }
        }
    });
}

fn next_flush_step(entry: &SessionEntry) -> FlushStep {
    let mut inner = entry
        .delivery
        .inner
        .lock()
        .expect("delivery state mutex poisoned");
    loop {
        let Some(front) = inner.queue.front() else {
            inner.flusher_running = false;
            return FlushStep::Finished;
        };
        let (front_quiet, front_allow_blocked) = (front.quiet_window, front.allow_while_blocked);
        let (is_exited, is_blocked) = process_flags(entry);

        if is_exited {
            let drained: Vec<QueuedDelivery> = inner.queue.drain(..).collect();
            inner.flusher_running = false;
            drop(inner);
            cancel_on_exit(drained);
            return FlushStep::Finished;
        }

        if is_blocked && !front_allow_blocked {
            let item = inner.queue.pop_front().expect("queue checked non-empty");
            let depth = inner.queue.len();
            resolve(
                item,
                DeliveryStatus::BlockedRefused,
                0,
                depth,
                Some(BLOCKED_REFUSED_REASON.to_owned()),
            );
            continue;
        }

        return match draft_remaining_wait(&inner.draft, Instant::now(), front_quiet) {
            DraftWait::Ready => {
                let item = inner.queue.pop_front().expect("queue checked non-empty");
                if let Some(key) = item.idempotency_key.clone() {
                    inner.delivered_keys.insert(key);
                }
                FlushStep::Send(item)
            }
            wait => FlushStep::Wait(wait),
        };
    }
}

fn process_flags(entry: &SessionEntry) -> (bool, bool) {
    let st = entry.state.lock().expect("session state mutex poisoned");
    (
        st.process.is_exited(),
        st.status.state == AgentState::Blocked,
    )
}

fn cancel_on_exit(drained: Vec<QueuedDelivery>) {
    for item in drained {
        resolve(
            item,
            DeliveryStatus::Cancelled,
            0,
            0,
            Some("session exited before delivery could be sent".to_owned()),
        );
    }
}

async fn send_queued_item(entry: &SessionEntry, item: QueuedDelivery) {
    let result = submit_to_entry(entry, &item.text, item.submit).await;
    let depth = entry.delivery.queued_len();
    match result {
        Ok(outcome) => {
            let reason = stuck_reason(entry, &outcome);
            if let Some(message) = reason.as_deref() {
                eprintln!(
                    "wells: delivery {} not submitted: {message}",
                    item.delivery_id
                );
            }
            resolve(
                item,
                DeliveryStatus::Sent,
                outcome.bytes_written,
                depth,
                reason,
            );
        }
        Err(err) => resolve(item, DeliveryStatus::Cancelled, 0, depth, Some(err.message)),
    }
}

fn resolve(
    item: QueuedDelivery,
    status: DeliveryStatus,
    bytes_written: usize,
    queued_depth: usize,
    reason: Option<String>,
) {
    if let Some(tx) = item.responder {
        let _ = tx.send(DeliveryResolution {
            status,
            bytes_written,
            waited_ms: item.enqueued_at.elapsed().as_millis() as u64,
            queued_depth,
            reason,
        });
    }
}

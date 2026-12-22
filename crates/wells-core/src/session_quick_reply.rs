use std::time::Instant;

use wells_protocol::{
    AgentState, AgentStatus, DaemonEvent, JsonRpcError, SessionQuickReplyParams,
    SessionQuickReplyResult,
};

use super::session_submit::submit_to_entry;
use super::{SessionEntry, SessionManager, current_unix_ms, write_entry_pty_bytes};
use crate::keys::encode_send_payload;

pub fn quick_reply_uses_submit(text: &str, no_enter: bool) -> bool {
    !no_enter && text.chars().count() > 1
}

impl SessionManager {
    pub async fn quick_reply(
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
        let bytes_written = write_reply(&entry, &params, &payload).await?;
        let current = self.mark_replied(&entry);
        Ok(SessionQuickReplyResult {
            session_id: entry.id.clone(),
            bytes_written,
            status: current,
        })
    }

    fn mark_replied(&self, entry: &SessionEntry) -> AgentStatus {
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
            (previous, guard.status.clone(), changed)
        };
        if changed {
            self.emit_event(DaemonEvent::SessionStatusChanged {
                session_id: entry.id.clone(),
                name: entry.name.clone(),
                previous,
                current: current.clone(),
                timestamp_ms: current.updated_at_ms,
            });
        }
        current
    }
}

async fn write_reply(
    entry: &SessionEntry,
    params: &SessionQuickReplyParams,
    payload: &[u8],
) -> Result<usize, JsonRpcError> {
    if !quick_reply_uses_submit(&params.text, params.no_enter) {
        return write_entry_pty_bytes(entry, payload, &params.target);
    }
    let outcome = submit_to_entry(entry, &params.text, true)
        .await
        .map_err(|err| {
            if entry.is_exited() {
                JsonRpcError::session_already_exited(&params.target)
            } else {
                err
            }
        })?;
    if outcome.is_stuck() {
        return Err(JsonRpcError::timeout(outcome.stuck_message(&params.target)));
    }
    Ok(outcome.bytes_written)
}

#[cfg(test)]
mod tests {
    use super::quick_reply_uses_submit;

    #[test]
    fn multi_char_replies_use_the_separate_enter_submit_path() {
        assert!(quick_reply_uses_submit("Proceed with option 2", false));
        assert!(quick_reply_uses_submit("no", false));
        assert!(quick_reply_uses_submit("回覆", false));
    }

    #[test]
    fn single_key_and_no_enter_replies_keep_one_raw_write() {
        assert!(!quick_reply_uses_submit("y", false));
        assert!(!quick_reply_uses_submit("1", false));
        assert!(!quick_reply_uses_submit("é", false));
        assert!(!quick_reply_uses_submit("long text", true));
        assert!(!quick_reply_uses_submit("", false));
    }
}

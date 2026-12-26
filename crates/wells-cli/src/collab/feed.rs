use std::path::Path;
use std::time::Duration;

use wells_protocol::collab::{
    CollabAckParams, CollabAckResult, CollabAuth, CollabEventsParams, CollabEventsResult,
    EventCursor, collab_method, limits,
};

use super::client::{CALL_TIMEOUT, CallError, call_with_timeout};

pub fn parse_cursor(raw: &str) -> Result<EventCursor, String> {
    if raw == "acked" {
        return Ok(EventCursor::Acked);
    }
    raw.parse()
        .map(EventCursor::Seq)
        .map_err(|_| format!("invalid cursor {raw:?}: use a sequence number or \"acked\""))
}

pub async fn fetch(
    socket: &Path,
    auth: &CollabAuth,
    since: EventCursor,
    limit: Option<u32>,
    wait_ms: Option<u64>,
) -> Result<CollabEventsResult, CallError> {
    let params = CollabEventsParams {
        as_id: auth.as_id.clone(),
        token: auth.token.clone(),
        since,
        limit,
        wait_ms,
        follow: false,
    };
    let wait = wait_ms.unwrap_or(0).min(limits::EVENTS_WAIT_MS_MAX);
    let timeout = CALL_TIMEOUT + Duration::from_millis(wait);
    call_with_timeout(socket, collab_method::EVENTS, &params, timeout).await
}

pub async fn acknowledge(
    socket: &Path,
    auth: &CollabAuth,
    seq: u64,
) -> Result<CollabAckResult, CallError> {
    let params = CollabAckParams {
        as_id: auth.as_id.clone(),
        token: auth.token.clone(),
        seq,
    };
    call_with_timeout(socket, collab_method::ACK, &params, CALL_TIMEOUT).await
}

use serde::{Deserialize, Serialize};
use wells_protocol::collab::{MessageDirection, MessageInfo, MessageState};
use wells_protocol::{DeliveryStatus, MessageEnvelope};

pub const LAUNCH_ARGUMENT_REASON: &str =
    "passed to the agent as its launch argument; not typed into the terminal";
pub const INTERRUPTED_REASON: &str = "the daemon stopped before the delivery outcome was known";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub info: MessageInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_seq: Option<u64>,
}

pub fn can_transition(from: MessageState, to: MessageState) -> bool {
    use MessageState::*;
    match from {
        Accepted => matches!(
            to,
            Queued | Typed | Replied | TimedOut | BlockedRefused | Cancelled | DuplicateIgnored
        ),
        Queued => matches!(to, Typed | Replied | TimedOut | BlockedRefused | Cancelled),
        Typed | TimedOut => matches!(to, Replied),
        Stored => matches!(to, Fetched | Acked),
        Fetched => matches!(to, Acked),
        Replied | BlockedRefused | Cancelled | DuplicateIgnored | Acked => false,
    }
}

pub fn allows_retry(state: MessageState) -> bool {
    matches!(
        state,
        MessageState::BlockedRefused | MessageState::Cancelled
    )
}

pub fn state_for_delivery(status: DeliveryStatus, stuck: bool) -> MessageState {
    match status {
        DeliveryStatus::Sent if stuck => MessageState::TimedOut,
        DeliveryStatus::Sent => MessageState::Typed,
        DeliveryStatus::Queued => MessageState::Queued,
        DeliveryStatus::TimedOut => MessageState::TimedOut,
        DeliveryStatus::Cancelled => MessageState::Cancelled,
        DeliveryStatus::BlockedRefused => MessageState::BlockedRefused,
        DeliveryStatus::DuplicateIgnored => MessageState::DuplicateIgnored,
    }
}

impl MessageRecord {
    pub fn new(
        msg_id: String,
        task_id: &str,
        direction: MessageDirection,
        client_msg_id: Option<String>,
        re: Option<String>,
        now_ms: u64,
    ) -> Self {
        let state = match direction {
            MessageDirection::ToWorker => MessageState::Accepted,
            MessageDirection::ToCollaborator => MessageState::Stored,
        };
        Self {
            info: MessageInfo {
                msg_id,
                task_id: task_id.to_owned(),
                direction,
                state,
                client_msg_id,
                re,
                delivery_id: None,
                reason: None,
                forwarded: Vec::new(),
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            },
            event_seq: None,
        }
    }

    pub fn with_reason(self, reason: &str) -> Self {
        Self {
            info: MessageInfo {
                reason: Some(reason.to_owned()),
                ..self.info
            },
            ..self
        }
    }

    pub fn advanced(&self, change: &Advance, now_ms: u64) -> Option<Self> {
        if !can_transition(self.info.state, change.state) {
            return None;
        }
        Some(Self {
            info: MessageInfo {
                state: change.state,
                reason: change.reason.clone(),
                delivery_id: change
                    .delivery_id
                    .clone()
                    .or_else(|| self.info.delivery_id.clone()),
                updated_at_ms: now_ms,
                ..self.info.clone()
            },
            event_seq: self.event_seq,
        })
    }

    pub fn is_unsettled(&self) -> bool {
        matches!(
            self.info.state,
            MessageState::Accepted | MessageState::Queued
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advance {
    pub state: MessageState,
    pub reason: Option<String>,
    pub delivery_id: Option<String>,
}

impl Advance {
    pub fn to(state: MessageState) -> Self {
        Self {
            state,
            reason: None,
            delivery_id: None,
        }
    }

    pub fn because(self, reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..self
        }
    }
}

pub fn collab_envelope(collaborator: &str, msg_id: &str) -> MessageEnvelope {
    let from = format!("collab:{collaborator}");
    MessageEnvelope {
        reply: Some(format!("wells send {from} --re {msg_id} \"...\"")),
        from,
        msg: Some(msg_id.to_owned()),
        ..MessageEnvelope::default()
    }
}

#[cfg(test)]
#[path = "tests_messages.rs"]
mod tests;

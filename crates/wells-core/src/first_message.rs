use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::templates::{LABEL_FIRST_MESSAGE_DETAIL, LABEL_FIRST_MESSAGE_STATUS};

pub const PENDING_EXITED_REASON: &str = "session exited before the first message was delivered";
pub const PENDING_REASON: &str = "first message not delivered yet";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstMessageState {
    pub sent: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl FirstMessageState {
    pub fn is_failure(&self) -> bool {
        !self.sent && self.status != "not_requested" && self.status != "pending"
    }

    pub fn warning(&self) -> Option<String> {
        if self.sent || self.status == "not_requested" {
            return None;
        }
        Some(match &self.reason {
            Some(reason) => format!("First message not delivered: {reason}"),
            None => format!("First message not delivered ({})", self.status),
        })
    }
}

pub fn first_message_state(
    labels: &BTreeMap<String, String>,
    process_exited: bool,
) -> Option<FirstMessageState> {
    let status = labels.get(LABEL_FIRST_MESSAGE_STATUS)?.trim();
    if status.is_empty() {
        return None;
    }
    let detail = labels
        .get(LABEL_FIRST_MESSAGE_DETAIL)
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty());
    let sent = matches!(status, "passed_as_arg" | "sent_after_ready");
    let (status, reason) = match (status, process_exited) {
        ("pending", true) => (
            "session_exited_before_ready".to_owned(),
            Some(PENDING_EXITED_REASON.to_owned()),
        ),
        ("pending", false) => ("pending".to_owned(), Some(PENDING_REASON.to_owned())),
        (other, _) => (other.to_owned(), detail),
    };
    Some(FirstMessageState {
        sent,
        status,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::FirstMessageOutcome;

    fn labels(outcome: &FirstMessageOutcome) -> BTreeMap<String, String> {
        outcome.to_labels()
    }

    #[test]
    fn no_label_means_no_state() {
        assert_eq!(first_message_state(&BTreeMap::new(), false), None);
        let blank = BTreeMap::from([(LABEL_FIRST_MESSAGE_STATUS.to_owned(), " ".to_owned())]);
        assert_eq!(first_message_state(&blank, false), None);
    }

    #[test]
    fn delivered_outcomes_are_sent() {
        for outcome in [
            FirstMessageOutcome::passed_as_arg(),
            FirstMessageOutcome::sent_after_ready(Some("osc7501 status: idle".into())),
        ] {
            let state = first_message_state(&labels(&outcome), true).expect("state");
            assert!(state.sent);
            assert!(!state.is_failure());
            assert_eq!(state.warning(), None);
        }
    }

    #[test]
    fn failures_carry_their_reason() {
        let state = first_message_state(
            &labels(&FirstMessageOutcome::send_failed("socket closed")),
            false,
        )
        .expect("state");
        assert!(!state.sent);
        assert_eq!(state.status, "send_failed");
        assert_eq!(state.reason.as_deref(), Some("socket closed"));
        assert!(state.is_failure());
        assert_eq!(
            state.warning().as_deref(),
            Some("First message not delivered: socket closed")
        );
        let timed_out =
            first_message_state(&labels(&FirstMessageOutcome::timed_out(500, None)), false)
                .expect("state");
        assert_eq!(timed_out.status, "timed_out");
        assert!(timed_out.reason.expect("reason").contains("500ms"));
    }

    #[test]
    fn pending_turns_into_failure_once_the_session_exits() {
        let pending = labels(&FirstMessageOutcome::pending());
        let live = first_message_state(&pending, false).expect("state");
        assert_eq!(live.status, "pending");
        assert!(!live.is_failure());
        assert!(live.warning().is_some());
        let exited = first_message_state(&pending, true).expect("state");
        assert_eq!(exited.status, "session_exited_before_ready");
        assert_eq!(exited.reason.as_deref(), Some(PENDING_EXITED_REASON));
        assert!(exited.is_failure());
    }

    #[test]
    fn not_requested_is_neither_sent_nor_a_warning() {
        let state = first_message_state(
            &labels(&FirstMessageOutcome::not_requested(
                crate::templates::FirstMessageMode::Stdin,
            )),
            false,
        )
        .expect("state");
        assert!(!state.sent);
        assert!(!state.is_failure());
        assert_eq!(state.warning(), None);
    }

    #[test]
    fn state_serializes_as_documented_json() {
        let state = FirstMessageState {
            sent: false,
            status: "timed_out".into(),
            reason: Some("late".into()),
        };
        assert_eq!(
            serde_json::to_value(&state).expect("json"),
            serde_json::json!({"sent": false, "status": "timed_out", "reason": "late"})
        );
    }
}

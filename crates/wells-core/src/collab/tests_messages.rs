use super::*;
use crate::message::render_envelope;

const ALL: [MessageState; 11] = [
    MessageState::Accepted,
    MessageState::Queued,
    MessageState::Typed,
    MessageState::Replied,
    MessageState::TimedOut,
    MessageState::BlockedRefused,
    MessageState::Cancelled,
    MessageState::DuplicateIgnored,
    MessageState::Stored,
    MessageState::Fetched,
    MessageState::Acked,
];

fn record(direction: MessageDirection) -> MessageRecord {
    MessageRecord::new("m-1".to_owned(), "k-1", direction, None, None, 1)
}

fn reachable(from: MessageState) -> Vec<MessageState> {
    ALL.into_iter()
        .filter(|to| can_transition(from, *to))
        .collect()
}

#[test]
fn worker_messages_only_move_forward() {
    use MessageState::*;
    assert_eq!(
        reachable(Accepted),
        vec![
            Queued,
            Typed,
            Replied,
            TimedOut,
            BlockedRefused,
            Cancelled,
            DuplicateIgnored
        ]
    );
    assert_eq!(
        reachable(Queued),
        vec![Typed, Replied, TimedOut, BlockedRefused, Cancelled]
    );
    assert_eq!(reachable(Typed), vec![Replied]);
    assert_eq!(reachable(TimedOut), vec![Replied]);
    for last in [Replied, BlockedRefused, Cancelled, DuplicateIgnored] {
        assert!(reachable(last).is_empty(), "{last:?}");
    }
}

#[test]
fn collaborator_messages_only_move_forward() {
    use MessageState::*;
    assert_eq!(reachable(Stored), vec![Fetched, Acked]);
    assert_eq!(reachable(Fetched), vec![Acked]);
    assert!(reachable(Acked).is_empty());
}

#[test]
fn a_stuck_enter_is_never_reported_as_typed() {
    assert_eq!(
        state_for_delivery(DeliveryStatus::Sent, false),
        MessageState::Typed
    );
    assert_eq!(
        state_for_delivery(DeliveryStatus::Sent, true),
        MessageState::TimedOut
    );
}

#[test]
fn delivery_statuses_map_one_to_one() {
    for (status, state) in [
        (DeliveryStatus::Queued, MessageState::Queued),
        (DeliveryStatus::TimedOut, MessageState::TimedOut),
        (DeliveryStatus::Cancelled, MessageState::Cancelled),
        (DeliveryStatus::BlockedRefused, MessageState::BlockedRefused),
        (
            DeliveryStatus::DuplicateIgnored,
            MessageState::DuplicateIgnored,
        ),
    ] {
        assert_eq!(state_for_delivery(status, true), state);
    }
}

#[test]
fn only_messages_that_never_reached_the_terminal_may_be_retried() {
    let retryable: Vec<_> = ALL.into_iter().filter(|s| allows_retry(*s)).collect();
    assert_eq!(
        retryable,
        vec![MessageState::BlockedRefused, MessageState::Cancelled]
    );
}

#[test]
fn a_late_typed_outcome_cannot_undo_a_reply() {
    let accepted = record(MessageDirection::ToWorker);
    let replied = accepted
        .advanced(&Advance::to(MessageState::Replied), 2)
        .expect("reply");
    assert_eq!(replied.advanced(&Advance::to(MessageState::Typed), 3), None);
}

#[test]
fn advancing_keeps_the_delivery_id_and_updates_the_reason() {
    let queued = record(MessageDirection::ToWorker)
        .advanced(
            &Advance {
                state: MessageState::Queued,
                reason: None,
                delivery_id: Some("dlv-1".to_owned()),
            },
            2,
        )
        .expect("queued");
    let failed = queued
        .advanced(&Advance::to(MessageState::Cancelled).because("gone"), 3)
        .expect("cancelled");
    assert_eq!(failed.info.delivery_id.as_deref(), Some("dlv-1"));
    assert_eq!(failed.info.reason.as_deref(), Some("gone"));
    assert_eq!(
        (failed.info.created_at_ms, failed.info.updated_at_ms),
        (1, 3)
    );
}

#[test]
fn the_envelope_names_the_collaborator_message_and_reply_command() {
    let rendered = render_envelope(&collab_envelope("friday", "m-9"), "do </wells> it");
    assert_eq!(
        rendered,
        r#"<wells from="collab:friday" msg="m-9" reply="wells send collab:friday --re m-9 \"...\"">do <\/wells> it</wells>"#
    );
}

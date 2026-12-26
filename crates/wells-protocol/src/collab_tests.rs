use std::collections::BTreeSet;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;

fn assert_round_trip<T>(value: &T, expected: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let encoded = serde_json::to_value(value).expect("serialize");
    assert_eq!(encoded, expected, "wire shape changed");
    let decoded: T = serde_json::from_value(expected).expect("deserialize");
    assert_eq!(&decoded, value, "round trip changed the value");
}

fn message_info() -> MessageInfo {
    MessageInfo {
        msg_id: "m-1767000000000-0a1b2c3d".into(),
        task_id: "k-1767000000000-00ff00ff".into(),
        direction: MessageDirection::ToWorker,
        state: MessageState::Typed,
        client_msg_id: Some("c-7".into()),
        re: None,
        delivery_id: Some("d-9".into()),
        reason: None,
        forwarded: vec![],
        created_at_ms: 1_767_000_000_000,
        updated_at_ms: 1_767_000_000_500,
    }
}

fn message_info_json() -> Value {
    json!({
        "msg_id": "m-1767000000000-0a1b2c3d",
        "task_id": "k-1767000000000-00ff00ff",
        "direction": "to_worker",
        "state": "typed",
        "client_msg_id": "c-7",
        "delivery_id": "d-9",
        "forwarded": [],
        "created_at_ms": 1_767_000_000_000u64,
        "updated_at_ms": 1_767_000_000_500u64
    })
}

fn task_result() -> TaskResult {
    TaskResult {
        task_id: "k-1".into(),
        status: ResultStatus::Done,
        summary: "fixed login".into(),
        branch: Some("feat/login".into()),
        commit: Some("1a2b3c4".into()),
        tests: vec![TestEvidence {
            command: "cargo test -p wells-core".into(),
            status: TestStatus::Pass,
            log_path: Some("logs/test.txt".into()),
        }],
        artifacts: vec![ArtifactRef {
            path: "docs/report.md".into(),
            size: 120,
            sha256: "ab".repeat(32),
        }],
        blockers: vec![],
        submitted_at_ms: 5,
        self_reported: true,
    }
}

fn task_result_json() -> Value {
    json!({
        "task_id": "k-1",
        "status": "done",
        "summary": "fixed login",
        "branch": "feat/login",
        "commit": "1a2b3c4",
        "tests": [{"command": "cargo test -p wells-core", "status": "pass", "log_path": "logs/test.txt"}],
        "artifacts": [{"path": "docs/report.md", "size": 120, "sha256": "ab".repeat(32)}],
        "blockers": [],
        "submitted_at_ms": 5,
        "self_reported": true
    })
}

fn task_info() -> TaskInfo {
    TaskInfo {
        task_id: "k-1".into(),
        owner: "friday".into(),
        session_id: SessionId::new("s-1"),
        address: Some("t3".into()),
        name: "fix-login".into(),
        cwd: "/work/wt".into(),
        agent: "claude".into(),
        state: TaskState::NeedsYou,
        client_task_id: None,
        created_at_ms: 1,
        last_result: None,
        messages: vec![],
    }
}

fn task_info_json() -> Value {
    json!({
        "task_id": "k-1",
        "owner": "friday",
        "session_id": "s-1",
        "address": "t3",
        "name": "fix-login",
        "cwd": "/work/wt",
        "agent": "claude",
        "state": "needs_you",
        "created_at_ms": 1,
        "messages": []
    })
}

#[test]
fn method_names_are_unique_and_namespaced() {
    let unique: BTreeSet<&str> = ALL_COLLAB_METHODS.iter().copied().collect();
    assert_eq!(unique.len(), ALL_COLLAB_METHODS.len());
    assert!(ALL_COLLAB_METHODS.iter().all(|m| m.starts_with("collab.")));
    assert_eq!(COLLAB_EVENT_NOTIFICATION, "collab.event");
    assert!(!unique.contains(COLLAB_EVENT_NOTIFICATION));
}

#[test]
fn error_codes_are_unique_and_avoid_existing_ranges() {
    let codes = [
        collab_error::CALL_FROM_SESSION,
        collab_error::NOT_OWNED,
        collab_error::UNKNOWN_COLLABORATOR,
        collab_error::BAD_TOKEN,
        collab_error::OUTSIDE_ROOTS,
        collab_error::AGENT_NOT_ALLOWED,
        collab_error::INVALID_RESULT,
        collab_error::SESSION_MISMATCH,
    ];
    let unique: BTreeSet<i32> = codes.iter().copied().collect();
    assert_eq!(unique.len(), codes.len());
    assert!(codes.iter().all(|c| (-32019..=-32010).contains(c)));
    assert_eq!(collab_error::CALL_FROM_SESSION, -32010);
    assert_eq!(collab_error::NOT_OWNED, -32011);
}

#[test]
fn collaborator_id_rules() {
    for ok in [
        "friday",
        "developer",
        "a",
        "hermes-2",
        &"a".repeat(limits::ID_MAX),
    ] {
        assert!(validate_collaborator_id(ok).is_ok(), "{ok}");
    }
    for bad in [
        "",
        "-lead",
        "Friday",
        "fri day",
        "fri_day",
        "user",
        "wells",
        "wells-bot",
        &"a".repeat(limits::ID_MAX + 1),
    ] {
        assert!(validate_collaborator_id(bad).is_err(), "{bad}");
    }
}

#[test]
fn enum_wire_values_are_snake_case() {
    let states = serde_json::to_value([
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
    ])
    .unwrap();
    assert_eq!(
        states,
        json!([
            "accepted",
            "queued",
            "typed",
            "replied",
            "timed_out",
            "blocked_refused",
            "cancelled",
            "duplicate_ignored",
            "stored",
            "fetched",
            "acked"
        ])
    );
    let tasks = serde_json::to_value([
        TaskState::Starting,
        TaskState::Working,
        TaskState::NeedsYou,
        TaskState::Done,
        TaskState::Error,
        TaskState::Exited,
        TaskState::Closed,
    ])
    .unwrap();
    assert_eq!(
        tasks,
        json!([
            "starting",
            "working",
            "needs_you",
            "done",
            "error",
            "exited",
            "closed"
        ])
    );
}

#[test]
fn shared_records_round_trip() {
    assert_round_trip(&message_info(), message_info_json());
    assert_round_trip(&task_result(), task_result_json());
    assert_round_trip(&task_info(), task_info_json());
    assert_round_trip(
        &CollaboratorInfo {
            id: "friday".into(),
            display: None,
            roots: vec!["/work".into()],
            bound_session_id: Some(SessionId::new("s-9")),
            created_at_ms: 1,
            open_tasks: 2,
            latest_seq: 40,
            acked_seq: 38,
        },
        json!({
            "id": "friday",
            "roots": ["/work"],
            "bound_session_id": "s-9",
            "created_at_ms": 1,
            "open_tasks": 2,
            "latest_seq": 40,
            "acked_seq": 38
        }),
    );
}

#[test]
fn event_cursor_accepts_number_or_acked_only() {
    assert_eq!(serde_json::to_value(EventCursor::Seq(7)).unwrap(), json!(7));
    assert_eq!(
        serde_json::to_value(EventCursor::Acked).unwrap(),
        json!("acked")
    );
    assert_eq!(
        serde_json::from_value::<EventCursor>(json!(0)).unwrap(),
        EventCursor::Seq(0)
    );
    assert_eq!(
        serde_json::from_value::<EventCursor>(json!("acked")).unwrap(),
        EventCursor::Acked
    );
    assert!(serde_json::from_value::<EventCursor>(json!("latest")).is_err());
    assert!(serde_json::from_value::<EventCursor>(json!(-1)).is_err());
    assert!(serde_json::from_value::<EventCursor>(json!(null)).is_err());
}

#[test]
fn collaborator_params_carry_auth_inline_and_reject_unknown_fields() {
    let params = CollabEventsParams {
        as_id: "friday".into(),
        token: "secret".into(),
        since: EventCursor::Acked,
        limit: Some(50),
        wait_ms: None,
        follow: false,
    };
    assert_round_trip(
        &params,
        json!({"as": "friday", "token": "secret", "since": "acked", "limit": 50, "follow": false}),
    );
    assert_eq!(
        params.auth(),
        CollabAuth {
            as_id: "friday".into(),
            token: "secret".into()
        }
    );
    let unknown = json!({"as": "friday", "token": "t", "task": "k-1", "text": "hi", "allow_while_blocked": true});
    assert!(serde_json::from_value::<CollabSendParams>(unknown).is_err());
    let missing_token = json!({"as": "friday", "task": "k-1"});
    assert!(serde_json::from_value::<CollabCloseParams>(missing_token).is_err());
}

#[test]
fn dispatch_params_have_no_command_args_or_env() {
    let params = CollabDispatchParams {
        as_id: "friday".into(),
        token: "t".into(),
        name: "fix-login".into(),
        cwd: "/work/wt".into(),
        agent: "claude".into(),
        message: Some("do it".into()),
        client_task_id: None,
    };
    assert_round_trip(
        &params,
        json!({"as": "friday", "token": "t", "name": "fix-login", "cwd": "/work/wt", "agent": "claude", "message": "do it"}),
    );
    for extra in ["args", "env", "command"] {
        let mut raw = serde_json::to_value(&params).unwrap();
        raw[extra] = json!(["x"]);
        assert!(
            serde_json::from_value::<CollabDispatchParams>(raw).is_err(),
            "{extra} must be rejected"
        );
    }
}

#[test]
fn register_list_and_worker_params_round_trip() {
    assert_round_trip(
        &CollabRegisterParams {
            id: "friday".into(),
            roots: vec!["/work".into()],
            display: None,
            bind_session: Some("t2".into()),
            replace: false,
        },
        json!({"id": "friday", "roots": ["/work"], "bind_session": "t2", "replace": false}),
    );
    assert_round_trip(&CollabListParams {}, json!({}));
    assert_round_trip(
        &CollabInboxPostParams {
            session_id: SessionId::new("s-1"),
            collaborator: "friday".into(),
            text: "done".into(),
            re: Some("m-1".into()),
        },
        json!({"session_id": "s-1", "collaborator": "friday", "text": "done", "re": "m-1"}),
    );
    assert_round_trip(
        &CollabResultSubmitParams {
            session_id: SessionId::new("s-1"),
            status: ResultStatus::Blocked,
            summary: "need a key".into(),
            branch: None,
            commit: None,
            tests: vec![],
            artifacts: vec!["out.txt".into()],
            blockers: vec!["missing API key".into()],
        },
        json!({
            "session_id": "s-1",
            "status": "blocked",
            "summary": "need a key",
            "tests": [],
            "artifacts": ["out.txt"],
            "blockers": ["missing API key"]
        }),
    );
}

#[test]
fn results_round_trip() {
    assert_round_trip(
        &CollabEventsResult {
            events: vec![],
            next_since: 9,
            acked_seq: 4,
            oldest_seq: 1,
            latest_seq: 9,
        },
        json!({"events": [], "next_since": 9, "acked_seq": 4, "oldest_seq": 1, "latest_seq": 9}),
    );
    assert_round_trip(
        &CollabCloseResult {
            task_id: "k-1".into(),
            session_id: SessionId::new("s-1"),
            killed: true,
            removed: true,
        },
        json!({"task_id": "k-1", "session_id": "s-1", "killed": true, "removed": true}),
    );
    assert_round_trip(
        &CollabEventsSubscribed {
            subscribed: true,
            replayed: 3,
        },
        json!({"subscribed": true, "replayed": 3}),
    );
    assert_round_trip(&CollabAckResult { acked_seq: 3 }, json!({"acked_seq": 3}));
}

#[test]
fn event_record_flattens_type_and_data() {
    let status = CollabEvent {
        seq: 42,
        event_id: CollabEvent::event_id_for("friday", 42),
        ts_ms: 1_767_000_000_000,
        task_id: Some("k-1".into()),
        session_id: Some(SessionId::new("s-1")),
        payload: CollabEventPayload::Status {
            state: StatusEventState::Done,
            message: Some("tests pass".into()),
            exit_code: None,
            signal: None,
        },
    };
    assert_round_trip(
        &status,
        json!({
            "seq": 42,
            "event_id": "friday:42",
            "ts_ms": 1_767_000_000_000u64,
            "task_id": "k-1",
            "session_id": "s-1",
            "type": "status",
            "data": {"state": "done", "message": "tests pass"}
        }),
    );
}

#[test]
fn every_event_payload_round_trips() {
    let payloads = vec![
        (
            CollabEventPayload::TaskStarted { task: task_info() },
            json!({"type": "task_started", "data": {"task": task_info_json()}}),
        ),
        (
            CollabEventPayload::Status {
                state: StatusEventState::Exited,
                message: None,
                exit_code: Some(3),
                signal: None,
            },
            json!({"type": "status", "data": {"state": "exited", "exit_code": 3}}),
        ),
        (
            CollabEventPayload::Delivery {
                message: message_info(),
            },
            json!({"type": "delivery", "data": {"message": message_info_json()}}),
        ),
        (
            CollabEventPayload::Message {
                message: message_info(),
                body: None,
                body_path: Some("/state/messages/x.md".into()),
            },
            json!({"type": "message", "data": {"message": message_info_json(), "body_path": "/state/messages/x.md"}}),
        ),
        (
            CollabEventPayload::Result {
                result: task_result(),
            },
            json!({"type": "result", "data": {"result": task_result_json()}}),
        ),
        (
            CollabEventPayload::TaskClosed {
                killed: true,
                removed: false,
            },
            json!({"type": "task_closed", "data": {"killed": true, "removed": false}}),
        ),
    ];
    for (seq, (payload, wire)) in payloads.into_iter().enumerate() {
        let seq = seq as u64 + 1;
        let event = CollabEvent {
            seq,
            event_id: CollabEvent::event_id_for("friday", seq),
            ts_ms: 10,
            task_id: None,
            session_id: None,
            payload,
        };
        let mut expected = json!({"seq": seq, "event_id": format!("friday:{seq}"), "ts_ms": 10});
        let obj = expected.as_object_mut().unwrap();
        for (k, v) in wire.as_object().unwrap() {
            obj.insert(k.clone(), v.clone());
        }
        assert_round_trip(&event, expected);
    }
}

#[test]
fn gap_event_uses_zero_seq_and_range_id() {
    let gap = CollabEvent::gap("friday", 1, 17, 99);
    assert!(gap.is_gap());
    assert_round_trip(
        &gap,
        json!({
            "seq": 0,
            "event_id": "friday:gap:1-17",
            "ts_ms": 99,
            "type": "gap",
            "data": {"from_seq": 1, "to_seq": 17}
        }),
    );
}

#[test]
fn unknown_event_type_is_rejected() {
    let raw = json!({"seq": 1, "event_id": "friday:1", "ts_ms": 1, "type": "approve", "data": {}});
    assert!(serde_json::from_value::<CollabEvent>(raw).is_err());
}

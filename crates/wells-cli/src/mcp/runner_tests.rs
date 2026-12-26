use std::sync::Mutex;

use super::*;
use wells_core::discover::{DiscoverInput, assemble_discover_report};
use wells_protocol::collab::EventCursor;

struct FakeBackend {
    response: Result<Value, BackendError>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Backend for FakeBackend {
    async fn discover(&self) -> DiscoverReport {
        assemble_discover_report(DiscoverInput {
            cli_path: "/opt/wells".into(),
            cli_version: "9.9.9".into(),
            socket: "/tmp/d.sock".into(),
            state_dir: "/tmp/st".into(),
            status: Err("no daemon here".into()),
            sessions: Vec::new(),
            env_session_id: None,
            agents: Vec::new(),
        })
    }

    async fn call<P, R>(&self, method: &str, params: &P) -> Result<R, BackendError>
    where
        P: Serialize + Sync,
        R: DeserializeOwned + Send,
    {
        let params = serde_json::to_value(params).expect("params JSON");
        self.calls
            .lock()
            .expect("calls")
            .push((method.to_owned(), params));
        let value = self.response.clone()?;
        Ok(serde_json::from_value(value).expect("canned result shape"))
    }
}

struct Fixture {
    tools: CollabTools<FakeBackend>,
}

fn fake_auth(id: &str) -> Result<CollabAuth, String> {
    if id != "friday" {
        return Err(format!("no token for {id}"));
    }
    Ok(CollabAuth {
        as_id: id.to_owned(),
        token: "s3cret".to_owned(),
    })
}

impl Fixture {
    fn new(response: Result<Value, BackendError>) -> Self {
        Self {
            tools: CollabTools {
                backend: FakeBackend {
                    response,
                    calls: Mutex::new(Vec::new()),
                },
                collaborator: "friday".to_owned(),
                load_auth: fake_auth,
            },
        }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.tools.backend.calls.lock().expect("calls").clone()
    }
}

async fn check(call: ToolCall, method: &str, params: Value, result: Value, summary: &str) {
    let fixture = Fixture::new(Ok(result.clone()));
    let success = fixture.tools.run(call).await.expect("tool success");
    let mut expected = params;
    expected["as"] = json!("friday");
    expected["token"] = json!("s3cret");
    assert_eq!(fixture.calls(), [(method.to_owned(), expected)]);
    assert_eq!(
        success.data, result,
        "{method} must pass the result through"
    );
    assert!(
        success.summary.contains(summary),
        "{method}: {:?} lacks {summary:?}",
        success.summary
    );
}

async fn failure_for(err: BackendError) -> ToolFailure {
    let fixture = Fixture::new(Err(err));
    let call = ToolCall::Tasks {
        include_closed: false,
    };
    fixture.tools.run(call).await.expect_err("tool failure")
}

fn task() -> Value {
    json!({
        "task_id": "k-1", "owner": "friday", "session_id": "s-1", "name": "fix",
        "cwd": "/work", "agent": "claude", "state": "needs_you", "created_at_ms": 1,
        "last_result": {
            "task_id": "k-1", "status": "done", "summary": "all fixed", "tests": [],
            "artifacts": [], "blockers": [], "submitted_at_ms": 2, "self_reported": true
        },
        "messages": []
    })
}

fn message(state: &str) -> Value {
    json!({
        "msg_id": "m-1", "task_id": "k-1", "direction": "to_worker", "state": state,
        "forwarded": [], "created_at_ms": 1, "updated_at_ms": 1
    })
}

#[tokio::test]
async fn read_tools_forward_frozen_params() {
    check(
        ToolCall::Tasks {
            include_closed: true,
        },
        "collab.task_list",
        json!({ "include_closed": true }),
        json!({ "tasks": [task()] }),
        "k-1 fix [needs_you]",
    )
    .await;
    check(
        ToolCall::Task { task: "k-1".into() },
        "collab.task_get",
        json!({ "task": "k-1" }),
        task(),
        "self-reported done: all fixed",
    )
    .await;
    check(
        ToolCall::Read {
            task: "k-1".into(),
            lines: 7,
        },
        "collab.read",
        json!({ "task": "k-1", "lines": 7 }),
        json!({ "task_id": "k-1", "session_id": "s-1", "content": "$ ok", "lines": 1 }),
        "$ ok",
    )
    .await;
}

#[tokio::test]
async fn events_forward_cursor_and_wait_without_follow() {
    let events = json!({
        "events": [
            { "seq": 0, "event_id": "friday:gap:1-2", "ts_ms": 1, "type": "gap",
              "data": { "from_seq": 1, "to_seq": 2 } },
            { "seq": 3, "event_id": "friday:3", "ts_ms": 1, "task_id": "k-1", "type": "status",
              "data": { "state": "done" } }
        ],
        "next_since": 3, "acked_seq": 0, "oldest_seq": 3, "latest_seq": 3
    });
    for (since, wire) in [
        (EventCursor::Acked, json!("acked")),
        (EventCursor::Seq(2), json!(2)),
    ] {
        check(
            ToolCall::Events {
                since,
                limit: 10,
                wait_ms: 30_000,
            },
            "collab.events",
            json!({ "since": wire, "limit": 10, "wait_ms": 30_000, "follow": false }),
            events.clone(),
            "#3 k-1 status done\n2 events; continue with since=3",
        )
        .await;
    }
}

#[tokio::test]
async fn mutation_tools_forward_frozen_params() {
    check(
        ToolCall::Dispatch {
            name: "fix".into(),
            cwd: "/work".into(),
            agent: "claude".into(),
            message: "go".into(),
            client_task_id: Some("t-1".into()),
        },
        "collab.dispatch",
        json!({ "name": "fix", "cwd": "/work", "agent": "claude", "message": "go", "client_task_id": "t-1" }),
        task(),
        "k-1 fix",
    )
    .await;
    check(
        ToolCall::Ack { seq: 4 },
        "collab.ack",
        json!({ "seq": 4 }),
        json!({ "acked_seq": 4 }),
        "acknowledged up to 4",
    )
    .await;
    check(
        ToolCall::Close { task: "k-1".into() },
        "collab.close",
        json!({ "task": "k-1" }),
        json!({ "task_id": "k-1", "session_id": "s-1", "killed": true, "removed": true }),
        "closed k-1",
    )
    .await;
}

#[tokio::test]
async fn send_reports_the_delivery_state_honestly() {
    for (state, summary) in [
        ("typed", "message m-1 typed"),
        ("queued", "not typed yet"),
        ("timed_out", "not confirmed"),
        ("replied", "already answered"),
        ("blocked_refused", "waiting for a human"),
        ("duplicate_ignored", "already sent earlier"),
    ] {
        check(
            ToolCall::Send {
                task: "k-1".into(),
                text: "hi".into(),
                client_msg_id: None,
            },
            "collab.send",
            json!({ "task": "k-1", "text": "hi" }),
            message(state),
            summary,
        )
        .await;
    }
}

#[tokio::test]
async fn every_daemon_error_code_has_a_name() {
    for (code, name) in [
        (collab_error::CALL_FROM_SESSION, "call_from_session"),
        (collab_error::NOT_OWNED, "not_owned"),
        (collab_error::UNKNOWN_COLLABORATOR, "unknown_collaborator"),
        (collab_error::BAD_TOKEN, "bad_token"),
        (collab_error::OUTSIDE_ROOTS, "outside_roots"),
        (collab_error::AGENT_NOT_ALLOWED, "agent_not_allowed"),
        (collab_error::INVALID_RESULT, "invalid_result"),
        (collab_error::SESSION_MISMATCH, "session_mismatch"),
        (error_code::INVALID_PARAMS, "invalid_arguments"),
        (error_code::SESSION_NOT_FOUND, "session_not_found"),
        (error_code::SESSION_ALREADY_EXITED, "session_already_exited"),
        (error_code::TIMEOUT, "timeout"),
        (error_code::INTERNAL_ERROR, "internal_error"),
        (-1, "internal_error"),
    ] {
        let failure = failure_for(BackendError::Rpc {
            code,
            message: "why".into(),
        })
        .await;
        assert_eq!(
            failure.data,
            json!({ "error": { "code": name, "message": "why" } })
        );
    }
}

#[tokio::test]
async fn an_old_daemon_is_reported_as_too_old() {
    let failure = failure_for(BackendError::Rpc {
        code: error_code::METHOD_NOT_FOUND,
        message: "method not found".into(),
    })
    .await;
    assert_eq!(failure.data["error"]["code"], "daemon_too_old");
}

#[tokio::test]
async fn a_stopped_daemon_is_marked_not_running() {
    let failure = failure_for(BackendError::Unavailable("no socket".into())).await;
    assert_eq!(failure.data["error"]["code"], "daemon_not_running");
    assert_eq!(failure.data["daemon"], json!({ "running": false }));
}

#[tokio::test]
async fn discover_needs_no_token_but_other_tools_do() {
    let fixture = Fixture::new(Ok(json!({ "tasks": [] })));
    let stranger = CollabTools {
        collaborator: "nobody".to_owned(),
        ..fixture.tools
    };
    let report = stranger.run(ToolCall::Discover).await.expect("discover");
    assert_eq!(report.data["daemon"]["running"], false);
    assert!(report.summary.contains("not running"));
    let call = ToolCall::Tasks {
        include_closed: false,
    };
    let failure = stranger.run(call).await.expect_err("no token");
    assert_eq!(failure.data["error"]["code"], "not_registered");
    assert!(stranger.backend.calls.lock().expect("calls").is_empty());
}

use std::collections::BTreeMap;

use serde_json::json;
use wells_protocol::collab::{
    CollabEventPayload, CollabEventsResult, MessageInfo, MessageState, StatusEventState, TaskState,
};
use wells_protocol::{
    AgentState, ProcessState, SessionLabelParams, SessionReportParams, SessionUpdateMetaParams,
};

use super::store::SCHEMA_VERSION;
use super::*;
use crate::statefile::test_support::TempDir;

const OWNER: &str = "friday";
const UNUSED_PID: u32 = 999_999;

struct Fixture {
    dir: TempDir,
    service: Arc<CollabService>,
    token: String,
}

fn own_peer() -> PeerIdentity {
    PeerIdentity {
        euid: crate::paths::current_uid(),
        pid: i32::try_from(std::process::id()).expect("pid"),
    }
}

fn own_group() -> u32 {
    u32::try_from(process_ids(own_peer().pid).expect("own process").group).expect("group")
}

fn running(pid: u32) -> ProcessState {
    ProcessState::Running { pid }
}

fn open_service(dir: &TempDir) -> Arc<CollabService> {
    let sessions = Arc::new(SessionManager::new(dir.path().join("d.sock")));
    Arc::new(CollabService::open(dir.path(), sessions).expect("service"))
}

fn token_of(dir: &TempDir, id: &str) -> String {
    let path = dir.path().join("collab").join(id).join("token");
    std::fs::read_to_string(path)
        .expect("token")
        .trim()
        .to_owned()
}

async fn fixture(label: &str) -> Fixture {
    let dir = TempDir::new(label);
    let service = open_service(&dir);
    register(&service, &dir, OWNER).await.expect("register");
    let token = token_of(&dir, OWNER);
    Fixture {
        dir,
        service,
        token,
    }
}

async fn register(
    service: &Arc<CollabService>,
    dir: &TempDir,
    id: &str,
) -> Result<Value, JsonRpcError> {
    let params = json!({ "id": id, "roots": [dir.path()] });
    call(service, collab_method::REGISTER, params).await
}

async fn call(
    service: &Arc<CollabService>,
    method: &str,
    params: Value,
) -> Result<Value, JsonRpcError> {
    let req = JsonRpcRequest::new(1, method, Some(params));
    match service.handle(&req, Some(own_peer())).await? {
        CollabReply::Value(value) => Ok(value),
        CollabReply::Follow(value, _) => Ok(value),
    }
}

impl Fixture {
    async fn call(&self, method: &str, extra: Value) -> Result<Value, JsonRpcError> {
        let mut params = json!({ "as": OWNER, "token": self.token });
        let fields = extra.as_object().expect("object").clone();
        params.as_object_mut().expect("object").extend(fields);
        call(&self.service, method, params).await
    }

    async fn code(&self, method: &str, extra: Value) -> i32 {
        self.call(method, extra)
            .await
            .map_or_else(|err| err.code, |_| 0)
    }

    fn session(&self, id: &str, pid: u32, state: AgentState) -> SessionId {
        self.service
            .sessions
            .insert_test_session(id, Some(id), running(pid), state)
    }

    fn adopt_task(&self, task_id: &str, session: &SessionId) {
        let task = TaskRecord {
            schema_version: SCHEMA_VERSION,
            task_id: task_id.to_owned(),
            owner: OWNER.to_owned(),
            session_id: session.clone(),
            address: None,
            name: session.as_str().to_owned(),
            cwd: self.dir.path().to_string_lossy().into_owned(),
            agent: "claude".to_owned(),
            client_task_id: None,
            created_at_ms: 1,
            closed_at_ms: None,
            last_status: None,
            last_result: None,
            status_keys: Vec::new(),
            messages: Vec::new(),
        };
        let mut store = self.service.store();
        let found = store.get_mut(OWNER).expect("owner");
        found.save_task(task).expect("save task");
    }

    async fn events(&self, extra: Value) -> CollabEventsResult {
        let value = self
            .call(collab_method::EVENTS, extra)
            .await
            .expect("events");
        serde_json::from_value(value).expect("events result")
    }

    fn worker_params(&self, session: &SessionId, extra: Value) -> Value {
        let mut params = json!({ "session_id": session });
        let fields = extra.as_object().expect("object").clone();
        params.as_object_mut().expect("object").extend(fields);
        params
    }

    async fn post(&self, session: &SessionId, extra: Value) -> Result<MessageInfo, JsonRpcError> {
        let params = self.worker_params(session, extra);
        let value = call(&self.service, collab_method::INBOX_POST, params).await?;
        Ok(serde_json::from_value(value).expect("message"))
    }
}

#[test]
fn callers_must_be_identified_and_run_as_the_same_user() {
    let peer = own_peer();
    assert!(require_same_user(None, peer.euid).is_err());
    assert!(require_same_user(Some(peer), peer.euid + 1).is_err());
    assert_eq!(require_same_user(Some(peer), peer.euid), Ok(peer));
}

#[tokio::test]
async fn authorization_checks_identity_then_token_then_origin() {
    let fx = fixture("collab-auth-order").await;
    let list = |id: &str, token: &str| json!({ "as": id, "token": token });
    let code = async |params: Value| {
        call(&fx.service, collab_method::TASK_LIST, params)
            .await
            .map_or_else(|err| err.code, |_| 0)
    };
    assert_eq!(code(list(OWNER, &fx.token)).await, 0);
    fx.session("caller", own_group(), AgentState::Working);
    assert_eq!(
        code(list("nobody", "x")).await,
        collab_error::UNKNOWN_COLLABORATOR
    );
    assert_eq!(code(list(OWNER, "wrong")).await, collab_error::BAD_TOKEN);
    assert_eq!(
        code(list(OWNER, &fx.token)).await,
        collab_error::CALL_FROM_SESSION
    );
}

#[tokio::test]
async fn errors_never_repeat_the_token() {
    let fx = fixture("collab-token-leak").await;
    let err = call(
        &fx.service,
        collab_method::TASK_LIST,
        json!({ "as": OWNER, "token": "tok-guess" }),
    )
    .await
    .expect_err("bad token");
    assert!(
        !serde_json::to_string(&err)
            .expect("json")
            .contains("tok-guess")
    );
    let registered = fx.call(collab_method::TASK_LIST, json!({})).await;
    assert!(!registered.expect("list").to_string().contains(&fx.token));
}

#[tokio::test]
async fn registering_twice_needs_replace_and_rotates_the_token() {
    let fx = fixture("collab-replace").await;
    let err = register(&fx.service, &fx.dir, OWNER)
        .await
        .expect_err("duplicate");
    assert_eq!(err.code, wells_protocol::error_code::INVALID_PARAMS);
    let params = json!({ "id": OWNER, "roots": [fx.dir.path()], "replace": true });
    let value = call(&fx.service, collab_method::REGISTER, params)
        .await
        .expect("replace");
    let fresh = token_of(&fx.dir, OWNER);
    assert_eq!(value["created"], json!(false));
    assert_ne!(fresh, fx.token);
    assert!(!value.to_string().contains(&fresh));
    assert_eq!(
        fx.code(collab_method::TASK_LIST, json!({})).await,
        collab_error::BAD_TOKEN
    );
}

#[tokio::test]
async fn sessions_cannot_register_but_a_bound_session_may_call() {
    let fx = fixture("collab-bound").await;
    let bind = json!({
        "id": OWNER, "roots": [fx.dir.path()], "replace": true, "bind_session": "pane"
    });
    let pane = fx.session("pane", own_group(), AgentState::Working);
    assert_eq!(
        call(&fx.service, collab_method::REGISTER, bind)
            .await
            .expect_err("managed caller")
            .code,
        collab_error::CALL_FROM_SESSION
    );
    let bind_to = |session_id: &SessionId| {
        let mut store = fx.service.store();
        let found = store.get_mut(OWNER).expect("owner");
        let record = store::CollaboratorRecord {
            bound: Some(BoundSession {
                session_id: session_id.clone(),
                pgid: own_group(),
            }),
            ..found.record.clone()
        };
        found.save_record(record).expect("bind");
    };
    bind_to(&pane);
    assert_eq!(fx.code(collab_method::TASK_LIST, json!({})).await, 0);
    assert_eq!(
        fx.code(collab_method::SEND, json!({ "task": "pane", "text": "x" }))
            .await,
        collab_error::NOT_OWNED
    );
    bind_to(&SessionId::new("ended"));
    assert_eq!(
        fx.code(collab_method::TASK_LIST, json!({})).await,
        collab_error::CALL_FROM_SESSION
    );
}

#[tokio::test]
async fn relabelling_a_session_does_not_bring_it_into_scope() {
    let fx = fixture("collab-relabel").await;
    fx.session("mine", UNUSED_PID, AgentState::Working);
    fx.service
        .sessions
        .update_labels(SessionLabelParams {
            target: "mine".to_owned(),
            set: BTreeMap::from([("wells.owner".to_owned(), format!("collab:{OWNER}"))]),
            remove: Vec::new(),
        })
        .expect("label");
    for (method, extra) in [
        (collab_method::SEND, json!({ "task": "mine", "text": "x" })),
        (collab_method::READ, json!({ "task": "mine" })),
        (collab_method::CLOSE, json!({ "task": "mine" })),
        (collab_method::TASK_GET, json!({ "task": "mine" })),
    ] {
        assert_eq!(
            fx.code(method, extra).await,
            collab_error::NOT_OWNED,
            "{method}"
        );
    }
    assert!(fx.service.sessions.get("mine").is_ok());
}

#[tokio::test]
async fn scope_covers_descendants_until_the_task_closes() {
    let fx = fixture("collab-descendants").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.session("child", UNUSED_PID, AgentState::Working);
    fx.service
        .sessions
        .update_meta(SessionUpdateMetaParams {
            target: "child".to_owned(),
            parent_session_id: Some(worker.clone()),
            ..SessionUpdateMetaParams::default()
        })
        .expect("parent");
    fx.adopt_task("k-1", &worker);
    assert_eq!(
        fx.code(collab_method::READ, json!({ "task": "child" }))
            .await,
        0
    );
    {
        let mut store = fx.service.store();
        let found = store.get_mut(OWNER).expect("owner");
        let closed = TaskRecord {
            closed_at_ms: Some(2),
            ..found.tasks["k-1"].clone()
        };
        found.save_task(closed).expect("close");
    }
    for target in ["child", "worker", "k-1"] {
        assert_eq!(
            fx.code(collab_method::READ, json!({ "task": target }))
                .await,
            collab_error::NOT_OWNED,
            "{target}"
        );
    }
    let task = fx
        .call(collab_method::TASK_GET, json!({ "task": "k-1" }))
        .await
        .expect("closed task stays readable");
    assert_eq!(task["state"], json!(TaskState::Closed));
}

#[tokio::test]
async fn another_collaborators_task_is_not_owned() {
    let fx = fixture("collab-other").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    register(&fx.service, &fx.dir, "monday")
        .await
        .expect("register");
    let params = json!({
        "as": "monday", "token": token_of(&fx.dir, "monday"), "task": "worker", "text": "x"
    });
    let err = call(&fx.service, collab_method::SEND, params)
        .await
        .expect_err("foreign task");
    assert_eq!(err.code, collab_error::NOT_OWNED);
}

#[tokio::test]
async fn a_waiting_worker_refuses_messages_and_the_same_id_may_retry() {
    let fx = fixture("collab-blocked").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Blocked);
    fx.adopt_task("k-1", &worker);
    let send = json!({ "task": "k-1", "text": "go", "client_msg_id": "c-1" });
    let first = fx
        .call(collab_method::SEND, send.clone())
        .await
        .expect("send");
    let second = fx.call(collab_method::SEND, send).await.expect("retry");
    assert_eq!(first["state"], json!(MessageState::BlockedRefused));
    assert_eq!(second["state"], json!(MessageState::BlockedRefused));
    assert_ne!(first["msg_id"], second["msg_id"]);
}

#[tokio::test]
async fn an_unfinished_message_is_not_sent_again_under_the_same_id() {
    let fx = fixture("collab-duplicate").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    {
        let mut store = fx.service.store();
        let found = store.get_mut(OWNER).expect("owner");
        let accepted = messages::MessageRecord::new(
            "m-1".to_owned(),
            "k-1",
            wells_protocol::collab::MessageDirection::ToWorker,
            Some("c-1".to_owned()),
            None,
            1,
        );
        let task = found.tasks["k-1"].with_message(accepted);
        found.save_task(task).expect("save");
    }
    let again = fx
        .call(
            collab_method::SEND,
            json!({ "task": "k-1", "text": "go", "client_msg_id": "c-1" }),
        )
        .await
        .expect("duplicate");
    assert_eq!(again["state"], json!(MessageState::DuplicateIgnored));
    assert_eq!(again["msg_id"], json!("m-1"));
}

#[tokio::test]
async fn message_text_is_bounded_in_bytes() {
    let fx = fixture("collab-text").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Blocked);
    fx.adopt_task("k-1", &worker);
    let max = wells_protocol::collab::limits::TEXT_MAX_BYTES;
    for (text, expected) in [
        ("a".repeat(max), 0),
        (
            "a".repeat(max + 1),
            wells_protocol::error_code::INVALID_PARAMS,
        ),
        (" ".to_owned(), wells_protocol::error_code::INVALID_PARAMS),
    ] {
        let extra = json!({ "task": "k-1", "text": text });
        assert_eq!(fx.code(collab_method::SEND, extra).await, expected);
    }
}

#[tokio::test]
async fn worker_calls_must_come_from_the_claimed_session() {
    let fx = fixture("collab-mismatch").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    let post = json!({ "collaborator": OWNER, "text": "hi" });
    let err = fx.post(&worker, post.clone()).await.expect_err("outsider");
    assert_eq!(err.code, collab_error::SESSION_MISMATCH);
    let stranger = fx.session("stranger", own_group(), AgentState::Working);
    let err = fx.post(&stranger, post).await.expect_err("not a worker");
    assert_eq!(err.code, collab_error::NOT_OWNED);
    let submit = fx.worker_params(&stranger, json!({ "status": "done", "summary": "s" }));
    let err = call(&fx.service, collab_method::RESULT_SUBMIT, submit)
        .await
        .expect_err("not a worker");
    assert_eq!(err.code, collab_error::NOT_OWNED);
}

#[tokio::test]
async fn replies_move_from_stored_to_fetched_to_acked() {
    let fx = fixture("collab-reply-states").await;
    let worker = fx.session("worker", own_group(), AgentState::Working);
    fx.adopt_task("k-1", &worker);
    fx.post(&worker, json!({ "collaborator": OWNER, "text": "done" }))
        .await
        .expect("post");
    fx.service
        .sessions
        .mark_test_session_exited(worker.as_str(), 0);
    let state = || {
        let store = fx.service.store();
        let task = &store.get(OWNER).expect("owner").tasks["k-1"];
        task.messages[0].info.state
    };
    assert_eq!(state(), MessageState::Stored);
    let batch = fx.events(json!({ "since": 0 })).await;
    assert_eq!(state(), MessageState::Fetched);
    let ack = json!({ "seq": batch.next_since });
    fx.call(collab_method::ACK, ack).await.expect("ack");
    assert_eq!(state(), MessageState::Acked);
}

#[tokio::test]
async fn long_replies_are_stored_in_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture("collab-long").await;
    let worker = fx.session("worker", own_group(), AgentState::Working);
    fx.adopt_task("k-1", &worker);
    let text = "x".repeat(3_000);
    fx.post(&worker, json!({ "collaborator": OWNER, "text": text }))
        .await
        .expect("post");
    let event = fx
        .service
        .store()
        .get(OWNER)
        .expect("owner")
        .log
        .replay(0, 9);
    let CollabEventPayload::Message {
        body, body_path, ..
    } = &event.events[0].payload
    else {
        panic!("message event expected");
    };
    assert_eq!(body, &None);
    let path = body_path.as_deref().expect("path");
    assert_eq!(std::fs::read_to_string(path).expect("body"), text);
    let mode = std::fs::metadata(path).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn a_reply_must_name_a_message_sent_to_that_task() {
    let fx = fixture("collab-bad-re").await;
    let worker = fx.session("worker", own_group(), AgentState::Working);
    fx.adopt_task("k-1", &worker);
    let reply = json!({ "collaborator": OWNER, "text": "hi", "re": "m-unknown" });
    let err = fx.post(&worker, reply).await.expect_err("unknown re");
    assert_eq!(err.code, wells_protocol::error_code::INVALID_PARAMS);
    assert_eq!(
        fx.service.store().get(OWNER).expect("owner").log.last_seq(),
        0
    );
}

#[tokio::test]
async fn acknowledgements_are_monotonic_and_bounded() {
    let fx = fixture("collab-ack").await;
    let worker = fx.session("worker", own_group(), AgentState::Working);
    fx.adopt_task("k-1", &worker);
    for _ in 0..3 {
        fx.post(&worker, json!({ "collaborator": OWNER, "text": "hi" }))
            .await
            .expect("post");
    }
    fx.service
        .sessions
        .mark_test_session_exited(worker.as_str(), 0);
    let ack = async |seq: u64| fx.call(collab_method::ACK, json!({ "seq": seq })).await;
    assert_eq!(ack(2).await.expect("ack")["acked_seq"], json!(2));
    assert_eq!(ack(1).await.expect("ack")["acked_seq"], json!(2));
    assert!(ack(4).await.is_err());
    let rest = fx.events(json!({ "since": "acked" })).await;
    assert_eq!(rest.events.len(), 1);
    assert_eq!(
        (rest.acked_seq, rest.latest_seq, rest.oldest_seq),
        (2, 3, 1)
    );
}

#[tokio::test]
async fn a_cursor_from_the_future_falls_back_to_the_latest_event() {
    let fx = fixture("collab-future").await;
    let batch = fx.events(json!({ "since": 99 })).await;
    assert_eq!((batch.events.len(), batch.next_since), (0, 0));
}

#[tokio::test]
async fn waiting_returns_as_soon_as_an_event_arrives() {
    let fx = fixture("collab-wait").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    let waiting = fx.events(json!({ "since": 0, "wait_ms": 20_000 }));
    let arrival = async {
        tokio::task::yield_now().await;
        fx.service.observe(&exited(&worker));
    };
    let both = async { tokio::join!(waiting, arrival).0 };
    let batch = tokio::time::timeout(std::time::Duration::from_secs(5), both)
        .await
        .expect("woken early");
    assert_eq!(batch.events.len(), 1);
}

fn exited(session: &SessionId) -> wells_protocol::DaemonEvent {
    wells_protocol::DaemonEvent::SessionExited {
        session_id: session.clone(),
        name: None,
        exit_code: Some(3),
        signal: None,
        timestamp_ms: 5,
    }
}

fn statuses(fx: &Fixture) -> Vec<StatusEventState> {
    let store = fx.service.store();
    let replay = store.get(OWNER).expect("owner").log.replay(0, usize::MAX);
    replay
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            CollabEventPayload::Status { state, .. } => Some(*state),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn each_status_transition_is_recorded_once() {
    let fx = fixture("collab-status").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    fx.session("other", UNUSED_PID, AgentState::Working);
    let mut events = fx.service.sessions.subscribe_events();
    for (target, state) in [
        ("worker", AgentState::Blocked),
        ("worker", AgentState::Working),
        ("other", AgentState::Error),
        ("worker", AgentState::Done),
    ] {
        fx.service
            .sessions
            .report(SessionReportParams {
                target: target.to_owned(),
                state,
                app: None,
                message: None,
                session_hash: None,
                task_summary: None,
                choices: Vec::new(),
            })
            .expect("report");
    }
    while let Ok(event) = events.try_recv() {
        fx.service.observe(&event);
        fx.service.observe(&event);
    }
    fx.service.reconcile_all();
    fx.service.observe(&exited(&worker));
    fx.service.observe(&exited(&worker));
    assert_eq!(
        statuses(&fx),
        vec![
            StatusEventState::NeedsYou,
            StatusEventState::Done,
            StatusEventState::Exited
        ]
    );
}

#[tokio::test]
async fn a_restart_settles_messages_and_reports_lost_sessions_once() {
    let fx = fixture("collab-restart").await;
    let worker = fx.session("worker", UNUSED_PID, AgentState::Working);
    fx.adopt_task("k-1", &worker);
    {
        let mut store = fx.service.store();
        let found = store.get_mut(OWNER).expect("owner");
        let pending = messages::MessageRecord::new(
            "m-1".to_owned(),
            "k-1",
            wells_protocol::collab::MessageDirection::ToWorker,
            None,
            None,
            1,
        );
        let task = found.tasks["k-1"].with_message(pending);
        found.save_task(task).expect("save");
    }
    let mut fx = fx;
    for _ in 0..2 {
        fx.service = open_service(&fx.dir);
        fx.service.recover_after_restart();
    }
    let batch = fx.events(json!({ "since": 0 })).await;
    let seqs: Vec<u64> = batch.events.iter().map(|event| event.seq).collect();
    assert_eq!(seqs, vec![1, 2]);
    assert!(matches!(
        &batch.events[0].payload,
        CollabEventPayload::Delivery { message } if message.state == MessageState::TimedOut
    ));
    assert_eq!(statuses(&fx), vec![StatusEventState::Exited]);
}

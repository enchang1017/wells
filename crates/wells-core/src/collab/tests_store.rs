use std::os::unix::fs::PermissionsExt;

use wells_protocol::collab::{MessageDirection, MessageState};

use super::*;
use crate::statefile::test_support::TempDir;

const NOW: u64 = 1_800_000_000_000;

fn record(id: &str) -> CollaboratorRecord {
    CollaboratorRecord {
        schema_version: SCHEMA_VERSION,
        id: id.to_owned(),
        display: None,
        roots: vec![PathBuf::from("/work")],
        token_sha256: "digest".to_owned(),
        bound: None,
        created_at_ms: NOW,
        acked_seq: 0,
    }
}

fn task(id: &str, closed_at_ms: Option<u64>) -> TaskRecord {
    TaskRecord {
        schema_version: SCHEMA_VERSION,
        task_id: id.to_owned(),
        owner: "friday".to_owned(),
        session_id: SessionId::new("s1"),
        address: Some("t1".to_owned()),
        name: "worker".to_owned(),
        cwd: "/work".to_owned(),
        agent: "claude".to_owned(),
        client_task_id: None,
        created_at_ms: NOW,
        closed_at_ms,
        last_status: None,
        last_result: None,
        status_keys: Vec::new(),
        messages: Vec::new(),
    }
}

fn message(n: usize) -> MessageRecord {
    MessageRecord::new(
        format!("m-{n}"),
        "k-1",
        MessageDirection::ToWorker,
        None,
        None,
        NOW,
    )
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn registration_survives_reopen_with_private_files() {
    let dir = TempDir::new("collab-store");
    let mut store = CollabStore::open(dir.path(), NOW).expect("open");
    store
        .register(record("friday"), "secret-token", NOW)
        .expect("register");
    let root = dir.path().join(COLLAB_DIR);
    let home = root.join("friday");
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&home), 0o700);
    assert_eq!(mode(&home.join(TOKEN_FILE)), 0o600);
    assert_eq!(mode(&home.join(RECORD_FILE)), 0o600);
    let saved = fs::read_to_string(home.join(RECORD_FILE)).expect("record");
    assert!(!saved.contains("secret-token"));

    let reopened = CollabStore::open(dir.path(), NOW).expect("reopen");
    assert_eq!(
        reopened.get("friday").map(|c| c.record.clone()),
        Some(record("friday"))
    );
}

#[test]
fn tasks_survive_reopen_until_long_after_they_close() {
    let dir = TempDir::new("collab-store-tasks");
    let mut store = CollabStore::open(dir.path(), NOW).expect("open");
    store
        .register(record("friday"), "t", NOW)
        .expect("register");
    let found = store.get_mut("friday").expect("friday");
    for saved in [task("k-open", None), task("k-closed", Some(NOW))] {
        found.save_task(saved).expect("save");
    }
    let names = |at: u64| {
        let store = CollabStore::open(dir.path(), at).expect("reopen");
        let found = store.get("friday").expect("friday");
        found.tasks.keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(names(NOW), vec!["k-closed", "k-open"]);
    assert_eq!(names(NOW + MAX_EVENT_AGE_MS + 1), vec!["k-open"]);
}

#[test]
fn a_damaged_collaborator_is_skipped_but_still_counts_as_registered() {
    let dir = TempDir::new("collab-store-damaged");
    let mut store = CollabStore::open(dir.path(), NOW).expect("open");
    for id in ["friday", "monday"] {
        store.register(record(id), "t", NOW).expect("register");
    }
    let broken = dir.path().join("collab/friday/collaborator.json");
    fs::write(broken, b"{").expect("damage");
    let reopened = CollabStore::open(dir.path(), NOW).expect("reopen");
    assert!(reopened.get("friday").is_none());
    assert!(reopened.is_registered("friday"));
    assert!(reopened.get("monday").is_some());
}

#[test]
fn a_task_being_closed_no_longer_counts_as_open() {
    let dir = TempDir::new("collab-store-closing");
    let mut store = CollabStore::open(dir.path(), NOW).expect("open");
    store
        .register(record("friday"), "t", NOW)
        .expect("register");
    let found = store.get_mut("friday").expect("friday");
    found.save_task(task("k-1", None)).expect("save");
    assert_eq!(found.info().open_tasks, 1);
    found.closing.insert("k-1".to_owned());
    assert_eq!(found.info().open_tasks, 0);
}

#[test]
fn message_history_and_status_keys_are_bounded() {
    let full =
        (0..STORED_MESSAGES_MAX + 2).fold(task("k-1", None), |t, n| t.with_message(message(n)));
    assert_eq!(full.messages.len(), STORED_MESSAGES_MAX);
    assert!(full.message("m-1").is_none());
    let recent = full.recent_messages();
    assert_eq!(recent.len(), limits::TASK_MESSAGES_MAX);
    assert_eq!(
        recent.last().map(|m| m.msg_id.clone()),
        Some(format!("m-{}", STORED_MESSAGES_MAX + 1))
    );
    let keyed = (0..STATUS_KEYS_MAX + 1).fold(task("k-1", None), |t, n| {
        t.with_status(StatusEventState::Done, n.to_string())
    });
    assert_eq!(keyed.status_keys.len(), STATUS_KEYS_MAX);
    assert!(!keyed.status_keys.contains(&"0".to_owned()));
}

#[test]
fn replacing_a_message_leaves_the_others_alone() {
    let before = task("k-1", None)
        .with_message(message(1))
        .with_message(message(2));
    let changed = message(1)
        .advanced(
            &crate::collab::messages::Advance::to(MessageState::Typed),
            NOW,
        )
        .expect("typed");
    let after = before.with_replaced_message(changed);
    let states: Vec<_> = after.messages.iter().map(|m| m.info.state).collect();
    assert_eq!(states, vec![MessageState::Typed, MessageState::Accepted]);
}

#[test]
fn a_task_without_its_session_is_exited_and_a_closed_one_is_closed() {
    assert_eq!(task("k", None).info(None).state, TaskState::Exited);
    assert_eq!(task("k", Some(NOW)).info(None).state, TaskState::Closed);
}

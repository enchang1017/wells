use std::fs;

use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS, error_code};

use super::*;
use crate::statefile::test_support::TempDir;

fn info(id: &str, name: Option<&str>, created_at_ms: u64) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        name: name.map(str::to_owned),
        command: vec!["/bin/sh".into(), "-c".into(), "exit 3".into()],
        cwd: "/tmp/work".into(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms,
        process: ProcessState::Running { pid: 4321 },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: created_at_ms,
        },
    }
}

fn status(state: AgentState, app: Option<&str>, message: Option<&str>, at: u64) -> AgentStatus {
    AgentStatus {
        state,
        app: app.map(str::to_owned),
        message: message.map(str::to_owned),
        updated_at_ms: at,
    }
}

fn spawned(id: &str, name: Option<&str>, at: u64) -> DaemonEvent {
    DaemonEvent::SessionSpawned {
        session: info(id, name, at),
        timestamp_ms: at,
    }
}

fn changed(id: &str, from: AgentState, to: AgentState, at: u64) -> DaemonEvent {
    DaemonEvent::SessionStatusChanged {
        session_id: SessionId::new(id),
        name: None,
        previous: status(from, None, None, at - 1),
        current: status(to, Some("claude"), Some("Approve?"), at),
        timestamp_ms: at,
    }
}

fn exited(id: &str, exit_code: Option<i32>, signal: Option<&str>, at: u64) -> DaemonEvent {
    DaemonEvent::SessionExited {
        session_id: SessionId::new(id),
        name: None,
        exit_code,
        signal: signal.map(str::to_owned),
        timestamp_ms: at,
    }
}

fn removed(id: &str, at: u64) -> DaemonEvent {
    DaemonEvent::SessionRemoved {
        session_id: SessionId::new(id),
        name: None,
        timestamp_ms: at,
    }
}

fn kinds(record: &SessionRecord) -> Vec<&'static str> {
    record.events.iter().map(|e| e.kind.name()).collect()
}

#[test]
fn full_lifecycle_records_metadata_exit_code_and_status_history() {
    let record = SessionRecord::from_spawn(&info("abcd1234", Some("w"), 100), 100)
        .apply(&changed(
            "abcd1234",
            AgentState::Idle,
            AgentState::Working,
            200,
        ))
        .apply(&changed(
            "abcd1234",
            AgentState::Working,
            AgentState::Blocked,
            300,
        ))
        .apply(&exited("abcd1234", Some(3), None, 400))
        .apply(&removed("abcd1234", 500));

    assert_eq!(record.schema_version, SESSION_RECORD_SCHEMA_VERSION);
    assert_eq!(record.command, vec!["/bin/sh", "-c", "exit 3"]);
    assert_eq!(record.cwd, "/tmp/work");
    assert_eq!(record.created_at_ms, 100);
    assert_eq!(record.removed_at_ms, Some(500));
    assert_eq!(
        record.process,
        ProcessState::Exited {
            exit_code: Some(3),
            signal: None,
            exited_at_ms: 400
        }
    );
    assert_eq!(record.status.state, AgentState::Blocked);
    assert_eq!(
        kinds(&record),
        vec![
            "spawned",
            "status_changed",
            "status_changed",
            "exited",
            "removed"
        ]
    );
    let timestamps: Vec<u64> = record.events.iter().map(|e| e.timestamp_ms).collect();
    assert_eq!(timestamps, vec![100, 200, 300, 400, 500]);
    let history: Vec<(AgentState, AgentState)> = record
        .status_history()
        .map(|e| match &e.kind {
            AuditKind::StatusChanged { from, to, .. } => (*from, *to),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        history,
        vec![
            (AgentState::Idle, AgentState::Working),
            (AgentState::Working, AgentState::Blocked)
        ]
    );
    assert_eq!(
        record.events[0].kind,
        AuditKind::Spawned { pid: Some(4321) }
    );
}

#[test]
fn apply_is_immutable_and_ignores_foreign_or_duplicate_spawn_events() {
    let base = SessionRecord::from_spawn(&info("abcd1234", None, 10), 10);
    let snapshot = base.clone();
    let next = base.apply(&exited("abcd1234", None, Some("SIGKILL"), 20));
    assert_eq!(base, snapshot);
    assert_ne!(next, base);

    assert_eq!(base.apply(&exited("ffff0000", Some(1), None, 30)), base);
    assert_eq!(base.apply(&spawned("abcd1234", None, 40)), base);
}

#[test]
fn record_json_round_trips_with_flattened_tagged_entries() {
    let record = SessionRecord::from_spawn(&info("abcd1234", Some("w"), 1), 1)
        .apply(&changed("abcd1234", AgentState::Idle, AgentState::Done, 2))
        .apply(&exited("abcd1234", None, Some("SIGTERM"), 3));
    let json = serde_json::to_value(&record).expect("serialize");
    assert_eq!(json["events"][1]["kind"], "status_changed");
    assert_eq!(json["events"][1]["from"], "idle");
    assert_eq!(json["events"][1]["to"], "done");
    assert_eq!(json["events"][2]["signal"], "SIGTERM");
    assert!(json["events"][2].get("exit_code").is_none());
    let back: SessionRecord = serde_json::from_value(json).expect("deserialize");
    assert_eq!(back, record);
}

#[test]
fn event_cap_keeps_spawn_entry_and_newest_entries() {
    let mut record = SessionRecord::from_spawn(&info("abcd1234", None, 0), 0);
    let total_changes = MAX_RECORD_EVENTS as u64 + 25;
    for i in 1..=total_changes {
        record = record.apply(&changed(
            "abcd1234",
            AgentState::Idle,
            AgentState::Working,
            i,
        ));
    }
    assert_eq!(record.events.len(), MAX_RECORD_EVENTS);
    assert_eq!(record.dropped_events, 26);
    assert_eq!(record.events[0].kind.name(), "spawned");
    assert_eq!(record.events[1].timestamp_ms, 27);
    assert_eq!(
        record.events.last().map(|e| e.timestamp_ms),
        Some(total_changes)
    );
}

#[test]
fn cap_events_boundaries() {
    let entry = |t| AuditEntry {
        timestamp_ms: t,
        kind: AuditKind::Removed,
    };
    let (kept, dropped) = cap_events((0..3).map(entry).collect(), 3);
    assert_eq!((kept.len(), dropped), (3, 0));
    let (kept, dropped) = cap_events((0..5).map(entry).collect(), 3);
    let ts: Vec<u64> = kept.iter().map(|e| e.timestamp_ms).collect();
    assert_eq!((ts, dropped), (vec![0, 3, 4], 2));
}

#[test]
fn record_path_rejects_unsafe_ids() {
    let dir = Path::new("/state");
    assert_eq!(
        record_path(dir, &SessionId::new("ab_c-12")).expect("safe"),
        PathBuf::from("/state/sessions/ab_c-12.json")
    );
    for bad in ["", "../x", "a/b", "a.b", "a b", "é"] {
        assert!(
            matches!(
                record_path(dir, &SessionId::new(bad)),
                Err(CoreError::UnsafeSessionId { .. })
            ),
            "{bad:?} must be rejected"
        );
    }
}

#[test]
fn resolve_record_prefers_newest_name_then_id_then_unique_prefix() {
    let records = vec![
        SessionRecord::from_spawn(&info("aaaa1111", Some("dup"), 100), 100),
        SessionRecord::from_spawn(&info("aaaa2222", Some("dup"), 200), 200),
        SessionRecord::from_spawn(&info("bbbb3333", None, 300), 300),
    ];
    assert_eq!(
        resolve_record(&records, "dup").expect("name").id.as_str(),
        "aaaa2222"
    );
    assert_eq!(
        resolve_record(&records, "aaaa1111")
            .expect("id")
            .id
            .as_str(),
        "aaaa1111"
    );
    assert_eq!(
        resolve_record(&records, "bb").expect("prefix").id.as_str(),
        "bbbb3333"
    );
    assert_eq!(
        resolve_record(&records, "aaaa")
            .expect_err("ambiguous")
            .code,
        error_code::AMBIGUOUS_TARGET
    );
    assert_eq!(
        resolve_record(&records, "zzz").expect_err("missing").code,
        error_code::SESSION_NOT_FOUND
    );
    assert_eq!(
        resolve_record(&[], "").expect_err("empty").code,
        error_code::SESSION_NOT_FOUND
    );
}

#[test]
fn store_persists_each_event_and_scan_orders_records() {
    let tmp = TempDir::new("persist");
    let (store, reconciled) = SessionStore::open(tmp.path(), 1).expect("open");
    assert_eq!(reconciled, 0);

    for event in [
        spawned("bbbb0002", Some("second"), 20),
        spawned("aaaa0001", Some("first"), 10),
        changed("aaaa0001", AgentState::Idle, AgentState::Working, 30),
        exited("aaaa0001", Some(0), None, 40),
        removed("aaaa0001", 50),
        changed("aaaa0001", AgentState::Working, AgentState::Done, 60),
        exited("cccc0003", Some(1), None, 70),
    ] {
        store.record_event(&event).expect("record");
    }

    let scan = scan_records(tmp.path()).expect("scan");
    assert!(scan.invalid.is_empty());
    let ids: Vec<&str> = scan.records.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["aaaa0001", "bbbb0002"]);
    assert_eq!(
        kinds(&scan.records[0]),
        vec!["spawned", "status_changed", "exited", "removed"]
    );
    assert_eq!(kinds(&scan.records[1]), vec!["spawned"]);
}

#[test]
fn scan_skips_temp_and_foreign_files_and_reports_corrupt_records() {
    let tmp = TempDir::new("persist");
    let dir = sessions_dir(tmp.path());
    fs::create_dir_all(&dir).expect("mkdir");
    let good = SessionRecord::from_spawn(&info("abcd1234", None, 5), 5);
    write_json_atomic(&dir.join("abcd1234.json"), &good).expect("write good");
    fs::write(dir.join(".abcd1234.json.tmp-1-0"), "{").expect("temp");
    fs::write(dir.join("notes.txt"), "hi").expect("foreign");
    fs::write(dir.join("broken.json"), "{oops").expect("corrupt");

    let scan = scan_records(tmp.path()).expect("scan");
    assert_eq!(scan.records, vec![good]);
    assert_eq!(scan.invalid.len(), 1);
    assert!(scan.invalid[0].0.ends_with("broken.json"));
}

#[test]
fn scan_of_missing_state_dir_is_empty() {
    let tmp = TempDir::new("persist");
    let scan = scan_records(&tmp.path().join("never-created")).expect("scan");
    assert!(scan.records.is_empty() && scan.invalid.is_empty());
}

#[test]
fn reopening_store_marks_unfinished_records_lost_once() {
    let tmp = TempDir::new("persist");
    {
        let (store, _) = SessionStore::open(tmp.path(), 1).expect("open");
        store
            .record_event(&spawned("aaaa0001", None, 10))
            .expect("spawn a");
        store
            .record_event(&spawned("bbbb0002", None, 11))
            .expect("spawn b");
        store
            .record_event(&exited("bbbb0002", Some(7), None, 12))
            .expect("exit b");
    }

    let (_store, reconciled) = SessionStore::open(tmp.path(), 99).expect("reopen");
    assert_eq!(reconciled, 1);
    let scan = scan_records(tmp.path()).expect("scan");
    let lost = &scan.records[0];
    assert_eq!(kinds(lost), vec!["spawned", "lost"]);
    assert_eq!(
        lost.process,
        ProcessState::Exited {
            exit_code: None,
            signal: None,
            exited_at_ms: 99
        }
    );
    assert_eq!(kinds(&scan.records[1]), vec!["spawned", "exited"]);

    let (_store, reconciled_again) = SessionStore::open(tmp.path(), 100).expect("reopen 2");
    assert_eq!(reconciled_again, 0);
}

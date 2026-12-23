use std::fs;

use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS, error_code};

use super::*;
use crate::statefile::test_support::TempDir;

fn info(id: &str, name: Option<&str>, created_at_ms: u64) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: name.map(str::to_owned),
        labels: BTreeMap::new(),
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
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn status(state: AgentState, app: Option<&str>, message: Option<&str>, at: u64) -> AgentStatus {
    AgentStatus {
        state,
        app: app.map(str::to_owned),
        message: message.map(str::to_owned),
        updated_at_ms: at,
        attention: None,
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

#[test]
fn open_does_not_mark_lost_or_overwrite_record_owned_by_live_pid() {
    let tmp = TempDir::new("persist-h1-live");
    {
        let (store1, _) =
            SessionStore::open_with_owner(tmp.path(), 1, 1111, |_| false).expect("open store 1");
        store1
            .record_event(&spawned("live0001", Some("busy"), 10))
            .expect("spawn");
    }
    let path = record_path(tmp.path(), &SessionId::new("live0001")).expect("path");
    let before = fs::read(&path).expect("read before");

    // Second daemon (pid 2222) shares the same state dir while daemon 1111 is still alive.
    let (_store2, reconciled) =
        SessionStore::open_with_owner(tmp.path(), 99, 2222, |pid| pid == 1111)
            .expect("open store 2");
    assert_eq!(
        reconciled, 0,
        "live daemon's session must not be marked lost"
    );
    let after = fs::read(&path).expect("read after");
    assert_eq!(before, after, "live session file must not be overwritten");

    // Legacy record without daemon_pid whose child PID (4321) is still alive must also stay intact.
    let legacy = SessionRecord::from_spawn(&info("legc0001", None, 20), 20);
    let legacy_path = record_path(tmp.path(), &SessionId::new("legc0001")).expect("legacy path");
    write_json_atomic(&legacy_path, &legacy).expect("write legacy");
    let legacy_before = fs::read(&legacy_path).expect("read legacy before");

    let (_store3, reconciled_legacy) =
        SessionStore::open_with_owner(tmp.path(), 120, 3333, |pid| pid == 1111 || pid == 4321)
            .expect("open store 3");
    assert_eq!(reconciled_legacy, 0);
    assert_eq!(
        fs::read(&legacy_path).expect("read legacy after"),
        legacy_before
    );
}

#[test]
fn open_marks_lost_when_owning_pid_is_dead() {
    let tmp = TempDir::new("persist-h1-dead");
    {
        let (store1, _) =
            SessionStore::open_with_owner(tmp.path(), 1, 1111, |_| false).expect("open store 1");
        store1
            .record_event(&spawned("dead0001", Some("crashed"), 10))
            .expect("spawn");
    }

    // Even if orphaned child PID 4321 is still alive, owning daemon 1111 is dead -> mark lost.
    let (_store2, reconciled) =
        SessionStore::open_with_owner(tmp.path(), 99, 2222, |pid| pid == 4321)
            .expect("open store 2");
    assert_eq!(reconciled, 1);

    let scan = scan_records(tmp.path()).expect("scan");
    assert_eq!(scan.records.len(), 1);
    assert_eq!(kinds(&scan.records[0]), vec!["spawned", "lost"]);
    assert!(scan.records[0].is_finished());

    // Legacy record without daemon_pid whose child PID is dead -> also marked lost.
    let legacy = SessionRecord::from_spawn(&info("legc0002", None, 20), 20);
    let legacy_path = record_path(tmp.path(), &SessionId::new("legc0002")).expect("legacy path");
    write_json_atomic(&legacy_path, &legacy).expect("write legacy");
    let (_store3, reconciled_legacy) =
        SessionStore::open_with_owner(tmp.path(), 120, 3333, |_| false).expect("open store 3");
    assert_eq!(reconciled_legacy, 1);
}

#[test]
fn open_skips_unsafe_mismatched_and_corrupt_records_without_failing() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new("persist-m2");
    let dir = sessions_dir(tmp.path());
    fs::create_dir_all(&dir).expect("mkdir");

    // 1. Corrupt JSON file.
    fs::write(dir.join("corrupt.json"), "{broken").expect("write corrupt");

    // 2. Valid JSON with unsafe traversal id.
    let mut unsafe_rec = SessionRecord::from_spawn(&info("placeholder", None, 1), 1);
    unsafe_rec.id = SessionId::new("../escape");
    write_json_atomic(&dir.join("unsafe.json"), &unsafe_rec).expect("write unsafe");

    // 3. Filename/id mismatch: `alias.json` claims id `victim01`, while `victim01.json` is finished.
    let victim = SessionRecord::from_spawn(&info("victim01", Some("real"), 2), 2).apply(&exited(
        "victim01",
        Some(0),
        None,
        3,
    ));
    let victim_path = dir.join("victim01.json");
    write_json_atomic(&victim_path, &victim).expect("write victim");
    let victim_before = fs::read(&victim_path).expect("read victim before");

    let spoof = SessionRecord::from_spawn(&info("victim01", Some("spoof"), 4), 4);
    write_json_atomic(&dir.join("alias.json"), &spoof).expect("write mismatched alias");

    // 4. Legitimate unfinished record that MUST still be reconciled.
    let good = SessionRecord::from_spawn_with_daemon(&info("good0001", None, 5), 5, Some(1111));
    write_json_atomic(&dir.join("good0001.json"), &good).expect("write good");

    // SessionStore::open must succeed, reconcile only `good0001`, and leave `victim01.json` intact.
    let (store, reconciled) =
        SessionStore::open_with_owner(tmp.path(), 50, 2222, |_| false).expect("open succeeds");
    assert_eq!(reconciled, 1);
    assert_eq!(
        fs::read(&victim_path).expect("victim untouched"),
        victim_before
    );
    assert!(!tmp.path().join("escape.json").exists());

    let good_after: SessionRecord = read_json(&dir.join("good0001.json"))
        .expect("read good")
        .expect("present");
    assert_eq!(kinds(&good_after), vec!["spawned", "lost"]);

    // L2: sessions dir is 0700 and newly written records are 0600.
    let dir_mode = fs::metadata(&dir).expect("dir meta").permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "sessions dir must have 0700 permissions");

    store
        .record_event(&spawned("new00001", Some("after-open"), 60))
        .expect("store remains fully functional");
    let rec_mode = fs::metadata(dir.join("new00001.json"))
        .expect("file meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(rec_mode, 0o600, "session record must have 0600 permissions");
}

#[test]
fn failed_record_event_preserves_in_memory_live_state() {
    let tmp = TempDir::new("persist-m3");
    let (store, _) = SessionStore::open(tmp.path(), 1).expect("open");
    store
        .record_event(&spawned("aaaa0001", Some("w"), 10))
        .expect("spawn");

    // Replace the record file with a non-empty directory so `write_json_atomic` fails on rename.
    let target = record_path(tmp.path(), &SessionId::new("aaaa0001")).expect("path");
    fs::remove_file(&target).expect("remove file");
    fs::create_dir_all(target.join("blocker")).expect("create blocking dir");

    assert!(
        store
            .record_event(&changed(
                "aaaa0001",
                AgentState::Idle,
                AgentState::Working,
                20
            ))
            .is_err(),
        "status change write must fail"
    );
    assert!(
        store.record_event(&removed("aaaa0001", 30)).is_err(),
        "remove write must fail"
    );

    // Clear the blocker and emit a new event: live state must still exist and must NOT contain
    // the failed `Working` transition or have been evicted by the failed `Removed`.
    fs::remove_dir_all(&target).expect("remove blocker");
    store
        .record_event(&changed("aaaa0001", AgentState::Idle, AgentState::Done, 40))
        .expect("subsequent write succeeds because live state stayed intact");

    let persisted: SessionRecord = read_json(&target)
        .expect("read recovered")
        .expect("record exists");
    assert_eq!(kinds(&persisted), vec!["spawned", "status_changed"]);
    assert_eq!(persisted.status.state, AgentState::Done);
    assert_eq!(persisted.removed_at_ms, None);
}

#[test]
fn v1_session_record_deserializes_cleanly_and_v2_persists_meta_and_resume_command() {
    use wells_protocol::{AgentKind, TeamRole};

    // Legacy schema v1 record without `meta` or `last_resume_command`.
    let v1_json = serde_json::json!({
        "schema_version": 1,
        "id": "legacy01",
        "name": "old-worker",
        "command": ["claude", "--print"],
        "cwd": "/tmp/repo",
        "created_at_ms": 1000,
        "process": { "kind": "exited", "exit_code": 0, "exited_at_ms": 2000 },
        "status": { "state": "done", "updated_at_ms": 2000 },
        "events": [
            { "timestamp_ms": 1000, "kind": "spawned", "pid": 42 },
            { "timestamp_ms": 2000, "kind": "exited", "exit_code": 0 }
        ],
        "dropped_events": 0
    });
    let v1: SessionRecord =
        serde_json::from_value(v1_json).expect("v1 SessionRecord must deserialize");
    assert_eq!(v1.schema_version, 1);
    assert_eq!(v1.meta, SessionMeta::default());
    assert_eq!(v1.last_resume_command, None);

    // Schema v2 record tracks meta updates and computes `last_resume_command`.
    let mut spawn_info = info("v2000001", Some("lead"), 100);
    spawn_info.command = vec!["claude".into(), "--print".into()];
    spawn_info.meta = SessionMeta {
        agent_kind: Some(AgentKind::Claude),
        team_id: Some("team-1".into()),
        team_name: Some("Core".into()),
        role: TeamRole::Lead,
        ..SessionMeta::default()
    };

    let record = SessionRecord::from_spawn(&spawn_info, 100);
    assert_eq!(record.schema_version, 2);
    assert_eq!(record.meta.agent_kind, Some(AgentKind::Claude));
    assert_eq!(record.last_resume_command, None);

    let updated_meta = SessionMeta {
        agent_session_hash: Some("sess_998877".into()),
        task_summary: Some("Coordinate workers".into()),
        ..record.meta.clone()
    };
    let updated = record.apply(&DaemonEvent::SessionMetaUpdated {
        session_id: SessionId::new("v2000001"),
        name: Some("lead".into()),
        meta: updated_meta.clone(),
        labels: None,
        timestamp_ms: 150,
    });
    assert_eq!(updated.meta, updated_meta);
    assert_eq!(
        updated.last_resume_command,
        Some(vec![
            "claude".to_owned(),
            "--resume".to_owned(),
            "sess_998877".to_owned()
        ])
    );
    assert_eq!(kinds(&updated), vec!["spawned", "meta_updated"]);
}

#[test]
fn session_record_persists_address_and_labels_and_resolves_short_addresses() {
    let mut s1 = info("aaaa1111", Some("alpha"), 100);
    s1.address = Some("t1".into());
    s1.labels = BTreeMap::from([("env".into(), "dev".into())]);
    let rec1 = SessionRecord::from_spawn(&s1, 100);
    assert_eq!(rec1.address.as_deref(), Some("t1"));
    assert_eq!(rec1.labels.get("env").map(String::as_str), Some("dev"));

    let updated = rec1.apply(&DaemonEvent::SessionMetaUpdated {
        session_id: SessionId::new("aaaa1111"),
        name: Some("alpha".into()),
        meta: rec1.meta.clone(),
        labels: Some(BTreeMap::from([("stage".into(), "qa".into())])),
        timestamp_ms: 150,
    });
    assert!(!updated.labels.contains_key("env"));
    assert_eq!(updated.labels.get("stage").map(String::as_str), Some("qa"));

    let mut s2 = info("bbbb2222", Some("beta"), 200);
    s2.address = Some("t2".into());
    let rec2 = SessionRecord::from_spawn(&s2, 200);

    let records = vec![updated, rec2];
    assert_eq!(
        resolve_record(&records, "t1")
            .expect("resolve t1")
            .id
            .as_str(),
        "aaaa1111"
    );
    assert_eq!(
        resolve_record(&records, "T2")
            .expect("resolve T2")
            .id
            .as_str(),
        "bbbb2222"
    );
    assert_eq!(
        resolve_record(&records, "local:t1")
            .expect("resolve local:t1")
            .id
            .as_str(),
        "aaaa1111"
    );
}

#[test]
fn set_auto_title_persists_once_and_survives_later_events() {
    let tmp = TempDir::new("persist-title");
    let (store, _) = SessionStore::open(tmp.path(), 1).expect("open");
    let id = SessionId::new("aaaa0001");
    assert!(!store.set_auto_title(&id, "fix login").expect("unknown"));

    store
        .record_event(&spawned("aaaa0001", None, 10))
        .expect("spawn");
    assert!(!store.set_auto_title(&id, "   ").expect("blank"));
    assert!(store.set_auto_title(&id, "fix login").expect("first"));
    assert!(!store.set_auto_title(&id, "second prompt").expect("second"));
    store
        .record_event(&exited("aaaa0001", Some(0), None, 20))
        .expect("exit");

    let scan = scan_records(tmp.path()).expect("scan");
    assert_eq!(scan.records[0].auto_title.as_deref(), Some("fix login"));
    assert_eq!(kinds(&scan.records[0]), vec!["spawned", "exited"]);
}

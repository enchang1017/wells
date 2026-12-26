use std::os::unix::fs::PermissionsExt;

use wells_protocol::collab::StatusEventState;

use super::*;
use crate::statefile::test_support::TempDir;

const NOW: u64 = 1_800_000_000_000;
const ALL: usize = usize::MAX;

fn payload() -> CollabEventPayload {
    CollabEventPayload::Status {
        state: StatusEventState::Done,
        message: None,
        exit_code: None,
        signal: None,
    }
}

fn draft() -> EventDraft {
    EventDraft {
        task_id: Some("task-1".to_owned()),
        session_id: Some(SessionId::new("abc")),
        payload: payload(),
    }
}

fn open(dir: &TempDir) -> EventLog {
    EventLog::open("friday", dir.path().join("events.jsonl"), NOW).expect("open")
}

fn append(log: &mut EventLog, ts: u64) -> u64 {
    log.append(draft(), ts).expect("append").seq
}

fn stored(seq: u64, ts_ms: u64) -> CollabEvent {
    CollabEvent {
        seq,
        event_id: CollabEvent::event_id_for("friday", seq),
        ts_ms,
        task_id: None,
        session_id: None,
        payload: payload(),
    }
}

fn seed(dir: &TempDir, events: &[CollabEvent]) {
    let path = dir.path().join("events.jsonl");
    let bytes: Vec<u8> = events
        .iter()
        .flat_map(|event| encode_line(&path, event).expect("encode"))
        .collect();
    fs::write(path, bytes).expect("seed");
}

fn seqs(replay: &Replay) -> Vec<u64> {
    replay.events.iter().map(|event| event.seq).collect()
}

#[test]
fn an_empty_log_replays_nothing_and_has_no_gap() {
    let dir = TempDir::new("collab-log-empty");
    let log = open(&dir);
    assert_eq!(log.last_seq(), 0);
    assert_eq!(
        log.replay(0, ALL),
        Replay {
            gap: None,
            events: vec![]
        }
    );
}

#[test]
fn sequence_numbers_continue_after_reopen() {
    let dir = TempDir::new("collab-log-reopen");
    let mut log = open(&dir);
    assert_eq!(append(&mut log, NOW), 1);
    assert_eq!(append(&mut log, NOW), 2);
    drop(log);
    let mut reopened = open(&dir);
    assert_eq!(reopened.last_seq(), 2);
    assert_eq!(append(&mut reopened, NOW), 3);
    assert_eq!(seqs(&reopened.replay(0, ALL)), vec![1, 2, 3]);
}

#[test]
fn replay_returns_only_events_after_the_cursor() {
    let dir = TempDir::new("collab-log-replay");
    let mut log = open(&dir);
    for _ in 0..3 {
        append(&mut log, NOW);
    }
    assert_eq!(seqs(&log.replay(1, ALL)), vec![2, 3]);
    assert_eq!(seqs(&log.replay(3, ALL)), Vec::<u64>::new());
    assert_eq!(
        log.replay(u64::MAX, ALL),
        Replay {
            gap: None,
            events: vec![]
        }
    );
}

#[test]
fn event_ids_are_stable_across_replays() {
    let dir = TempDir::new("collab-log-ids");
    let mut log = open(&dir);
    let written = log.append(draft(), NOW).expect("append");
    assert_eq!(written.event_id, "friday:1");
    drop(log);
    assert_eq!(open(&dir).replay(0, ALL).events, vec![written]);
}

#[test]
fn a_limited_replay_resumes_from_its_cursor() {
    let dir = TempDir::new("collab-log-limit-replay");
    let mut log = open(&dir);
    for _ in 0..5 {
        append(&mut log, NOW);
    }
    let first = log.replay(0, 2);
    assert_eq!(seqs(&first), vec![1, 2]);
    assert_eq!(first.next_since(0), 2);
    assert_eq!(seqs(&log.replay(2, 2)), vec![3, 4]);
    assert_eq!(log.replay(5, 2).next_since(5), 5);
    assert_eq!(log.count_after(2), 3);
}

#[test]
fn a_gap_is_reported_first_and_never_stored() {
    let dir = TempDir::new("collab-log-gap-event");
    seed(&dir, &[stored(5, NOW)]);
    let log = open(&dir);
    let replay = log.replay(0, ALL);
    assert_eq!(replay.next_since(0), 5);
    let events = replay.into_events("friday", NOW);
    assert_eq!(events[0], CollabEvent::gap("friday", 1, 4, NOW));
    assert_eq!(events[1].seq, 5);
    let raw = fs::read_to_string(dir.path().join("events.jsonl")).expect("read");
    assert!(!raw.contains("gap"));
}

#[test]
fn a_torn_final_line_is_dropped_and_appending_still_works() {
    let dir = TempDir::new("collab-log-torn");
    let mut log = open(&dir);
    append(&mut log, NOW);
    drop(log);
    let path = dir.path().join("events.jsonl");
    let mut bytes = fs::read(&path).expect("read");
    bytes.extend_from_slice(b"{\"seq\":2,\"event");
    fs::write(&path, bytes).expect("tear");

    let mut recovered = open(&dir);
    assert_eq!(append(&mut recovered, NOW), 2);
    drop(recovered);
    assert_eq!(seqs(&open(&dir).replay(0, ALL)), vec![1, 2]);
}

#[test]
fn a_missing_final_newline_does_not_merge_records() {
    let dir = TempDir::new("collab-log-newline");
    let mut log = open(&dir);
    append(&mut log, NOW);
    drop(log);
    let path = dir.path().join("events.jsonl");
    let bytes = fs::read(&path).expect("read");
    fs::write(&path, &bytes[..bytes.len() - 1]).expect("strip newline");

    append(&mut open(&dir), NOW);
    assert_eq!(seqs(&open(&dir).replay(0, ALL)), vec![1, 2]);
}

#[test]
fn corrupt_and_out_of_order_lines_are_skipped() {
    let dir = TempDir::new("collab-log-corrupt");
    seed(&dir, &[stored(4, NOW), stored(3, NOW), stored(6, NOW)]);
    let path = dir.path().join("events.jsonl");
    let mut bytes = b"not json\n".to_vec();
    bytes.extend(fs::read(&path).expect("read"));
    fs::write(&path, bytes).expect("write");
    let log = open(&dir);
    assert_eq!(seqs(&log.replay(3, ALL)), vec![4, 6]);
    assert_eq!(log.last_seq(), 6);
}

#[test]
fn a_cursor_before_retention_reports_the_exact_gap() {
    let dir = TempDir::new("collab-log-gap");
    seed(&dir, &[stored(5, NOW), stored(6, NOW)]);
    let log = open(&dir);
    assert_eq!(log.replay(0, ALL).gap, Some((1, 4)));
    assert_eq!(log.replay(3, ALL).gap, Some((4, 4)));
    assert_eq!(log.replay(4, ALL).gap, None);
    assert_eq!(seqs(&log.replay(0, ALL)), vec![5, 6]);
}

#[test]
fn exceeding_the_event_limit_compacts_the_file() {
    let dir = TempDir::new("collab-log-limit");
    let events: Vec<CollabEvent> = (1..=limits::RETENTION_EVENTS as u64)
        .map(|s| stored(s, NOW))
        .collect();
    seed(&dir, &events);
    let mut log = open(&dir);
    assert_eq!(append(&mut log, NOW), limits::RETENTION_EVENTS as u64 + 1);
    let first_kept = (limits::RETENTION_EVENTS + 1 - COMPACT_TO) as u64 + 1;
    assert_eq!(log.replay(0, ALL).gap, Some((1, first_kept - 1)));
    let reopened = open(&dir);
    assert_eq!(reopened.replay(0, ALL), log.replay(0, ALL));
    assert_eq!(reopened.replay(0, ALL).events.len(), COMPACT_TO);
}

#[test]
fn old_events_expire_but_the_newest_keeps_the_sequence() {
    let dir = TempDir::new("collab-log-age");
    let old = NOW - MAX_EVENT_AGE_MS - 1;
    seed(&dir, &[stored(1, old), stored(2, old), stored(3, old)]);
    let mut log = open(&dir);
    assert_eq!(seqs(&log.replay(0, ALL)), vec![3]);
    assert_eq!(append(&mut log, NOW), 4);
}

#[test]
fn a_long_running_log_expires_old_events_on_append() {
    let dir = TempDir::new("collab-log-age-live");
    let mut log = open(&dir);
    append(&mut log, NOW);
    let later = NOW + MAX_EVENT_AGE_MS + 1;
    append(&mut log, later);
    assert_eq!(seqs(&log.replay(0, ALL)), vec![2]);
}

#[test]
fn the_log_file_is_private_before_and_after_compaction() {
    let dir = TempDir::new("collab-log-mode");
    let mode = || {
        fs::metadata(dir.path().join("events.jsonl"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    let mut log = open(&dir);
    append(&mut log, NOW);
    assert_eq!(mode(), 0o600);
    append(&mut log, NOW + MAX_EVENT_AGE_MS + 1);
    assert_eq!(mode(), 0o600);
}

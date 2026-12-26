use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Parser;
use wells_core::CoreError;
use wells_protocol::collab::{
    CollabEvent, CollabEventPayload, EventCursor, MessageState, ResultStatus, StatusEventState,
    TestStatus,
};
use wells_protocol::{JsonRpcError, SessionId, error_code};
use wells_test_harness::TestSandbox;

use super::auth::load_auth_from;
use super::bridge::{Sink, event_file_name, next_delay, parse_sink};
use super::client::CallError;
use super::feed::parse_cursor;
use super::output::{event_line, event_type, single_line};
use super::result::{ResultCommand, submit_params};
use super::send::post_params;
use super::*;

#[derive(Debug, Parser)]
struct CollabCli {
    #[command(subcommand)]
    action: CollabCommand,
}

#[derive(Debug, Parser)]
struct ResultCli {
    #[command(subcommand)]
    action: ResultCommand,
}

fn collab(args: &[&str]) -> Result<CollabCommand, clap::Error> {
    let argv = std::iter::once("collab").chain(args.iter().copied());
    CollabCli::try_parse_from(argv).map(|cli| cli.action)
}

fn submit(args: &[&str]) -> Result<wells_protocol::collab::CollabResultSubmitParams, String> {
    let argv = ["result", "submit", "--summary", "s"]
        .into_iter()
        .chain(args.iter().copied());
    let ResultCommand::Submit(parsed) = ResultCli::try_parse_from(argv)
        .map_err(|err| err.to_string())?
        .action;
    submit_params(&parsed, SessionId::new("s1"))
}

fn event(seq: u64, payload: CollabEventPayload) -> CollabEvent {
    CollabEvent {
        seq,
        event_id: CollabEvent::event_id_for("friday", seq),
        ts_ms: 1,
        task_id: Some("k-1".to_owned()),
        session_id: None,
        payload,
    }
}

fn status(message: &str) -> CollabEventPayload {
    CollabEventPayload::Status {
        state: StatusEventState::Done,
        message: Some(message.to_owned()),
        exit_code: None,
        signal: None,
    }
}

#[test]
fn every_acting_command_requires_an_identity() {
    for args in [
        vec!["send", "k-1", "hi"],
        vec!["read", "k-1"],
        vec!["task", "k-1"],
        vec!["tasks"],
        vec!["events"],
        vec!["ack", "3"],
        vec!["close", "k-1"],
        vec!["bridge", "--sink", "stdout"],
        vec!["dispatch", "--name", "n", "--cwd", "/", "--agent", "claude"],
    ] {
        assert!(collab(&args).is_err(), "{args:?}");
        let with_identity: Vec<_> = args.iter().copied().chain(["--as", "friday"]).collect();
        assert!(collab(&with_identity).is_ok(), "{args:?}");
    }
}

#[test]
fn registration_requires_a_root() {
    assert!(collab(&["register", "friday"]).is_err());
    assert!(collab(&["register", "friday", "--root", "a", "--root", "b"]).is_ok());
}

#[test]
fn sending_offers_no_way_to_press_keys_or_override_a_block() {
    for flag in ["--keys", "--raw", "--allow-while-blocked"] {
        assert!(collab(&["send", "--as", "friday", "k-1", "hi", flag]).is_err());
    }
}

#[test]
fn cursors_are_numbers_or_acked() {
    assert_eq!(parse_cursor("acked"), Ok(EventCursor::Acked));
    assert_eq!(parse_cursor("0"), Ok(EventCursor::Seq(0)));
    for bad in ["", "-1", "latest", "1.5"] {
        assert!(parse_cursor(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn only_stdout_and_file_sinks_exist() {
    assert_eq!(parse_sink("stdout"), Ok(Sink::Stdout));
    assert_eq!(
        parse_sink("file:/a:b"),
        Ok(Sink::File(PathBuf::from("/a:b")))
    );
    for bad in [
        "",
        "file",
        "file:",
        "stdout:x",
        "webhook:http://x",
        "hermes",
    ] {
        assert!(parse_sink(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn event_files_sort_by_sequence_and_a_gap_precedes_the_next_event() {
    let gap = CollabEvent::gap("friday", 1, 17, 1);
    let names = [
        event_file_name(&gap),
        event_file_name(&event(18, status("x"))),
        event_file_name(&event(100, status("x"))),
    ];
    assert_eq!(names[0], "00000000000000000017-gap.json");
    assert_eq!(names[1], "00000000000000000018-status.json");
    assert!(names.is_sorted());
}

#[test]
fn event_type_names_match_the_wire_format() {
    for payload in [
        status("x"),
        CollabEventPayload::Gap {
            from_seq: 1,
            to_seq: 2,
        },
        CollabEventPayload::TaskClosed {
            killed: true,
            removed: true,
        },
    ] {
        let wire = serde_json::to_value(&payload).expect("json");
        assert_eq!(wire["type"], event_type(&payload));
    }
}

#[test]
fn the_file_sink_writes_private_files_and_can_repeat_a_batch() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = sandbox.root_dir().join("sink");
    let sink = Sink::File(dir.clone());
    assert!(sink.check().is_err());
    std::fs::create_dir(&dir).expect("dir");
    assert_eq!(sink.check(), Ok(()));
    let events = [event(3, status("ok"))];
    for _ in 0..2 {
        sink.write(&events, 3).expect("write");
    }
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("list")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .collect();
    names.sort();
    assert_eq!(names, vec!["00000000000000000003-status.json", "cursor"]);
    for name in &names {
        let mode = std::fs::metadata(dir.join(name))
            .expect("meta")
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600, "{name}");
    }
    let saved = std::fs::read_to_string(dir.join(&names[0])).expect("event");
    let parsed: CollabEvent = serde_json::from_str(&saved).expect("event JSON");
    assert_eq!(parsed, events[0]);
    assert_eq!(
        std::fs::read_to_string(dir.join("cursor")).expect("cursor"),
        "3\n"
    );
}

#[test]
fn reconnect_delays_grow_to_a_limit() {
    let delays: Vec<_> =
        std::iter::successors(Some(Duration::from_millis(250)), |d| Some(next_delay(*d)))
            .take(8)
            .collect();
    assert_eq!(delays[1], Duration::from_millis(500));
    assert_eq!(delays[7], Duration::from_secs(5));
}

#[test]
fn an_old_daemon_is_named_as_the_cause() {
    let missing = JsonRpcError::new(error_code::METHOD_NOT_FOUND, "nope");
    let CallError::Refused(message) = CallError::from(CoreError::RpcError(missing)) else {
        panic!("a daemon answer is final");
    };
    assert!(message.contains("restart the Wells daemon"), "{message}");
    let closed = CoreError::ConnectionClosed {
        method: "collab.events".to_owned(),
    };
    assert!(matches!(CallError::from(closed), CallError::Unreachable(_)));
}

#[test]
fn tokens_are_read_only_for_valid_ids() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let state = sandbox.state_dir();
    let home = state.join("collab/friday");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::write(home.join("token"), "abc\n").expect("token");
    std::fs::write(state.join("token"), "other").expect("decoy");
    let auth = load_auth_from(state, "friday").expect("auth");
    assert_eq!(
        (auth.as_id.as_str(), auth.token.as_str()),
        ("friday", "abc")
    );
    for bad in ["monday", "..", "../collab/friday", "FRIDAY", ""] {
        assert!(load_auth_from(state, bad).is_err(), "{bad:?}");
    }
    std::fs::write(home.join("token"), "\n").expect("empty token");
    assert!(load_auth_from(state, "friday").is_err());
}

#[test]
fn test_evidence_is_grouped_by_position() {
    let params = submit(&[
        "--test",
        "a",
        "--test-status",
        "pass",
        "--test",
        "b",
        "--test-log",
        "/t/b.log",
        "--test-status",
        "fail",
    ])
    .expect("params");
    assert_eq!(params.status, ResultStatus::Done);
    let runs: Vec<_> = params
        .tests
        .iter()
        .map(|t| (t.command.as_str(), t.status, t.log_path.as_deref()))
        .collect();
    assert_eq!(
        runs,
        vec![
            ("a", TestStatus::Pass, None),
            ("b", TestStatus::Fail, Some("/t/b.log"))
        ]
    );
}

#[test]
fn incomplete_test_evidence_is_refused() {
    for args in [
        vec!["--test", "a"],
        vec!["--test-status", "pass"],
        vec!["--test-status", "pass", "--test", "a"],
        vec!["--test", "a", "--test", "b", "--test-status", "pass"],
        vec![
            "--test",
            "a",
            "--test-status",
            "pass",
            "--test-status",
            "fail",
        ],
        vec!["--test", "a", "--test-status", "maybe"],
    ] {
        assert!(submit(&args).is_err(), "{args:?}");
    }
}

#[test]
fn relative_artifacts_are_resolved_where_the_worker_runs() {
    let params = submit(&["--status", "blocked", "--artifact", "docs/r.md"]).expect("params");
    let expected = std::env::current_dir().expect("cwd").join("docs/r.md");
    assert_eq!(Path::new(&params.artifacts[0]), expected);
    assert_eq!(params.status, ResultStatus::Blocked);
}

#[test]
fn replies_need_a_collaborator_target_and_plain_text() {
    let message = |target: &str, text: Option<&str>, plain: bool| CollaboratorMessage {
        target: target.to_owned(),
        text: text.map(str::to_owned),
        re: Some("m-1".to_owned()),
        plain,
        json: false,
    };
    let session = || SessionId::new("s1");
    let params = post_params(&message("collab:friday", Some("hi"), true), session());
    let params = params.expect("params");
    assert_eq!(params.collaborator, "friday");
    assert_eq!(params.re.as_deref(), Some("m-1"));
    for bad in [
        message("worker", Some("hi"), true),
        message("collab:friday", None, true),
        message("collab:friday", Some("hi"), false),
    ] {
        assert!(post_params(&bad, session()).is_err());
    }
}

#[test]
fn undelivered_messages_fail_the_command() {
    let failed = format!("{:?}", ExitCode::FAILURE);
    for (state, fails) in [
        (MessageState::Typed, false),
        (MessageState::Queued, false),
        (MessageState::DuplicateIgnored, false),
        (MessageState::BlockedRefused, true),
        (MessageState::TimedOut, true),
    ] {
        assert_eq!(format!("{:?}", send_exit_code(state)) == failed, fails);
    }
}

#[test]
fn text_output_strips_terminal_control_characters() {
    assert_eq!(single_line("a\x1b[2Jb\nc"), "a [2Jb c");
    let line = event_line(&event(4, status("bad\x1b]0;x\x07")));
    assert!(!line.chars().any(char::is_control), "{line:?}");
}

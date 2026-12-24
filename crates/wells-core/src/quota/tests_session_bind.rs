use std::path::Path;

use super::{marker_holds, save_marker, session_marker_path, statusline_session_id};

const ID: &str = "0f1e2d3c-4b5a-4968-8776-655443322110";

#[test]
fn reads_a_valid_session_id_from_statusline_json() {
    let input = format!(r#"{{"session_id":" {ID} ","cwd":"/w","model":{{"id":"x"}}}}"#);
    assert_eq!(statusline_session_id(input.as_bytes()), Some(ID.to_owned()));
}

#[test]
fn rejects_missing_or_invalid_session_ids() {
    for input in [
        "",
        "not json",
        "[]",
        r#"{"cwd":"/w"}"#,
        r#"{"session_id":42}"#,
        r#"{"session_id":""}"#,
        r#"{"session_id":"null"}"#,
        r#"{"session_id":"abc"}"#,
        r#"{"session_id":"../../etc/passwd"}"#,
        r#"{"session_id":"has space here"}"#,
    ] {
        assert_eq!(statusline_session_id(input.as_bytes()), None, "{input}");
    }
}

#[test]
fn marker_lives_next_to_the_capture_file() {
    let marker = session_marker_path(Path::new("/s/quota/claude.json"), "sess-01_A");
    assert_eq!(
        marker.as_deref(),
        Some(Path::new("/s/quota/claude-sessions/sess-01_A.json"))
    );
}

#[test]
fn marker_refuses_unsafe_wells_ids() {
    let capture = Path::new("/s/quota/claude.json");
    for id in ["", " ", "../x", "a/b", "a.b", &"x".repeat(129)] {
        assert_eq!(session_marker_path(capture, id), None, "{id}");
    }
    assert_eq!(session_marker_path(Path::new(""), "abc"), None);
}

#[test]
fn marker_dedupes_and_latest_id_wins() {
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let capture = sandbox.state_dir().join("quota").join("claude.json");
    let marker = session_marker_path(&capture, "sess1").expect("marker");
    assert!(!marker_holds(&marker, ID));
    save_marker(&marker, ID).expect("save");
    assert!(marker_holds(&marker, ID));
    assert!(!marker_holds(
        &marker,
        "11111111-2222-4333-8444-555555555555"
    ));
    save_marker(&marker, "11111111-2222-4333-8444-555555555555").expect("overwrite");
    assert!(marker_holds(
        &marker,
        "11111111-2222-4333-8444-555555555555"
    ));
    assert!(!marker_holds(&marker, ID));
}

#[test]
fn corrupt_marker_is_treated_as_missing() {
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let marker = sandbox.state_dir().join("m.json");
    std::fs::write(&marker, b"{broken").expect("write");
    assert!(!marker_holds(&marker, ID));
}

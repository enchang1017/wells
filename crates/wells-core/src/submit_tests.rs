use std::sync::Mutex;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnterBehaviour {
    Submits,
    IgnoredTimes(usize),
    AlwaysIgnored,
}

struct FakeEditor {
    bracketed: bool,
    echo: bool,
    enter: Mutex<EnterBehaviour>,
    buffer: Mutex<String>,
    submitted: Mutex<Vec<String>>,
    writes: Mutex<Vec<Vec<u8>>>,
}

impl FakeEditor {
    fn new(enter: EnterBehaviour) -> Self {
        Self {
            bracketed: false,
            echo: true,
            enter: Mutex::new(enter),
            buffer: Mutex::new(String::new()),
            submitted: Mutex::new(Vec::new()),
            writes: Mutex::new(Vec::new()),
        }
    }

    fn submitted(&self) -> Vec<String> {
        self.submitted.lock().unwrap().clone()
    }

    fn writes(&self) -> Vec<Vec<u8>> {
        self.writes.lock().unwrap().clone()
    }

    fn press_enter(&self) {
        let mut enter = self.enter.lock().unwrap();
        match *enter {
            EnterBehaviour::AlwaysIgnored => {}
            EnterBehaviour::IgnoredTimes(n) if n > 0 => {
                *enter = EnterBehaviour::IgnoredTimes(n - 1);
            }
            _ => {
                let line = std::mem::take(&mut *self.buffer.lock().unwrap());
                self.submitted.lock().unwrap().push(line);
            }
        }
    }
}

impl SubmitTarget for FakeEditor {
    fn write_bytes(&self, bytes: &[u8]) -> Result<usize, JsonRpcError> {
        self.writes.lock().unwrap().push(bytes.to_vec());
        if bytes == SUBMIT_KEY {
            self.press_enter();
        } else {
            self.buffer
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(bytes));
        }
        Ok(bytes.len())
    }

    fn probe(&self) -> InputLineProbe {
        let cursor_row = if self.echo {
            format!("> {}", self.buffer.lock().unwrap())
        } else {
            String::new()
        };
        InputLineProbe {
            bracketed_paste: self.bracketed,
            previous_row: "status line".to_owned(),
            cursor_row,
        }
    }
}

fn fast_timing() -> SubmitTiming {
    SubmitTiming {
        enter_min_delay: Duration::from_millis(1),
        enter_max_delay: Duration::from_millis(5),
        verify_window: Duration::from_millis(5),
        poll_interval: Duration::from_millis(1),
        max_enter_attempts: 3,
    }
}

#[test]
fn encode_submit_body_wraps_only_when_bracketed_and_strips_embedded_end_marker() {
    assert_eq!(encode_submit_body("hello", false), b"hello".to_vec());
    assert_eq!(
        encode_submit_body("hello", true),
        b"\x1b[200~hello\x1b[201~".to_vec()
    );
    assert_eq!(
        encode_submit_body("a\x1b[201~b", true),
        b"\x1b[200~ab\x1b[201~".to_vec()
    );
    assert!(!encode_submit_body("line", true).contains(&b'\r'));
}

#[test]
fn submit_probe_uses_squashed_tail_of_last_non_empty_line() {
    assert_eq!(submit_probe("hi"), None);
    assert_eq!(submit_probe("   "), None);
    assert_eq!(submit_probe("echo one"), Some("echoone".to_owned()));
    assert_eq!(
        submit_probe("first\nsecond line\n\n"),
        Some("secondline".to_owned())
    );
    let long = "[wells] child worker (t2) done: finished the refactor";
    let probe = submit_probe(long).expect("probe");
    assert_eq!(probe.chars().count(), 16);
    assert!(long.replace(' ', "").ends_with(&probe));
}

#[test]
fn input_still_pending_detects_text_on_cursor_row_and_wrapped_tail() {
    let line = |prev: &str, cur: &str| InputLineProbe {
        bracketed_paste: false,
        previous_row: prev.to_owned(),
        cursor_row: cur.to_owned(),
    };
    assert!(input_still_pending("echoone", &line("", "$ echo one")));
    assert!(input_still_pending(
        "refactordone",
        &line("│ > please refactor │", "│ done          │")
    ));
    assert!(!input_still_pending("echoone", &line("$ echo one", "$ ")));
    assert!(!input_still_pending("true", &line("$ true", "$ ")));
    assert!(!input_still_pending("echoone", &line("$ echo one", "")));
    assert!(!input_still_pending("", &line("", "anything")));
}

#[tokio::test]
async fn submit_text_writes_body_and_enter_separately_and_confirms() {
    let editor = FakeEditor::new(EnterBehaviour::Submits);
    let outcome = submit_text(&editor, "run the tests", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(outcome.confirmation, SubmitConfirmation::Confirmed);
    assert_eq!(outcome.enter_attempts, 1);
    assert_eq!(outcome.bytes_written, "run the tests".len() + 1);
    assert_eq!(
        editor.writes(),
        vec![b"run the tests".to_vec(), b"\r".to_vec()]
    );
    assert_eq!(editor.submitted(), vec!["run the tests".to_owned()]);
}

#[tokio::test]
async fn submit_text_retries_enter_until_input_line_clears() {
    let editor = FakeEditor::new(EnterBehaviour::IgnoredTimes(1));
    let outcome = submit_text(&editor, "report back", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(outcome.confirmation, SubmitConfirmation::Confirmed);
    assert_eq!(outcome.enter_attempts, 2);
    assert_eq!(editor.submitted(), vec!["report back".to_owned()]);
}

#[tokio::test]
async fn submit_text_reports_stuck_after_retry_cap() {
    let editor = FakeEditor::new(EnterBehaviour::AlwaysIgnored);
    let outcome = submit_text(&editor, "never sent", &fast_timing())
        .await
        .expect("submit");
    assert!(outcome.is_stuck());
    assert_eq!(outcome.enter_attempts, 3);
    assert!(outcome.stuck_message("t1").contains("3 attempts"));
    assert!(editor.submitted().is_empty());
}

#[tokio::test]
async fn submit_text_without_echo_sends_one_enter_unverified() {
    let mut editor = FakeEditor::new(EnterBehaviour::Submits);
    editor.echo = false;
    let outcome = submit_text(&editor, "silent input", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(outcome.confirmation, SubmitConfirmation::Unverified);
    assert_eq!(outcome.enter_attempts, 1);
    assert_eq!(editor.submitted().len(), 1);
}

#[tokio::test]
async fn submit_text_short_text_never_retries() {
    let editor = FakeEditor::new(EnterBehaviour::AlwaysIgnored);
    let outcome = submit_text(&editor, "y", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(outcome.confirmation, SubmitConfirmation::Unverified);
    assert_eq!(outcome.enter_attempts, 1);
}

#[tokio::test]
async fn submit_text_uses_bracketed_paste_when_target_enabled_it() {
    let mut editor = FakeEditor::new(EnterBehaviour::Submits);
    editor.bracketed = true;
    let outcome = submit_text(&editor, "pasted", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(
        editor.writes(),
        vec![b"\x1b[200~pasted\x1b[201~".to_vec(), b"\r".to_vec()]
    );
    assert_eq!(outcome.enter_attempts, 1);
}

#[tokio::test]
async fn submit_text_with_empty_text_sends_only_enter() {
    let editor = FakeEditor::new(EnterBehaviour::Submits);
    let outcome = submit_text(&editor, "", &fast_timing())
        .await
        .expect("submit");
    assert_eq!(editor.writes(), vec![b"\r".to_vec()]);
    assert_eq!(outcome.bytes_written, 1);
}

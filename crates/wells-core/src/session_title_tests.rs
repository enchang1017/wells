use std::collections::BTreeMap;

use wells_protocol::{AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionMeta};

use super::*;
use crate::persist::SessionRecord;

fn capture(chunks: &[&[u8]]) -> Option<String> {
    let mut cap = InputTitleCapture::default();
    chunks.iter().find_map(|chunk| cap.feed(chunk))
}

fn record(name: Option<&str>, kind: AgentKind, cwd: &str) -> SessionRecord {
    SessionRecord {
        schema_version: 2,
        id: SessionId::new("abcd1234"),
        address: None,
        name: name.map(str::to_owned),
        labels: BTreeMap::new(),
        command: vec!["/bin/zsh".into()],
        cwd: cwd.into(),
        daemon_pid: None,
        created_at_ms: 1,
        process: ProcessState::Running { pid: 1 },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta {
            agent_kind: Some(kind),
            ..SessionMeta::default()
        },
        last_resume_command: None,
        removed_at_ms: None,
        auto_title: None,
        events: Vec::new(),
        dropped_events: 0,
    }
}

#[test]
fn normalize_title_flattens_trims_and_truncates() {
    assert_eq!(
        normalize_title("  fix   the\tlogin bug \n second").as_deref(),
        Some("fix the login bug")
    );
    let long = "a".repeat(60);
    let title = normalize_title(&long).expect("long");
    assert_eq!(title.chars().count(), AUTO_TITLE_MAX_CHARS);
    assert!(title.ends_with('…'));
    assert_eq!(normalize_title("\n\n  \n"), None);
}

#[test]
fn normalize_title_rejects_menu_answers_and_slash_commands() {
    for raw in [
        "1", "y", "12", "yes", "No", "ok", "/clear", "/exit", "--", "exit",
    ] {
        assert_eq!(normalize_title(raw), None, "{raw:?}");
    }
    assert_eq!(normalize_title("ls").as_deref(), Some("ls"));
    assert_eq!(
        normalize_title("/bin/ls -la").as_deref(),
        Some("/bin/ls -la")
    );
    assert_eq!(
        normalize_title("/review the diff").as_deref(),
        Some("/review the diff")
    );
}

#[test]
fn normalize_title_redacts_secrets() {
    let title = normalize_title("use key sk-ant-api03-abcdefghijklmnopqrstuvwxyz").expect("t");
    assert!(!title.contains("abcdefghijklmnop"), "{title}");
}

#[test]
fn capture_returns_first_meaningful_line_across_chunks() {
    assert_eq!(
        capture(&[b"git st", b"atus\r"]).as_deref(),
        Some("git status")
    );
    assert_eq!(
        capture(&[b"\r", b"1\r", b"refactor the parser\r"]).as_deref(),
        Some("refactor the parser")
    );
}

#[test]
fn capture_applies_backspace_ctrl_u_ctrl_c_and_ctrl_w() {
    assert_eq!(capture(&[b"lx\x7fs\r"]).as_deref(), Some("ls"));
    assert_eq!(
        capture(&[b"oops\x15make test\r"]).as_deref(),
        Some("make test")
    );
    assert_eq!(
        capture(&[b"rm -rf\x03cargo build\r"]).as_deref(),
        Some("cargo build")
    );
    assert_eq!(
        capture(&[b"cargo wrong\x17test\r"]).as_deref(),
        Some("cargo test")
    );
    assert_eq!(
        capture(&["caf\u{e9}\x7fe run\r".as_bytes()]).as_deref(),
        Some("cafe run")
    );
}

#[test]
fn capture_skips_escape_sequences_and_joins_bracketed_paste_lines() {
    assert_eq!(
        capture(&[b"\x1b[Ahello\x1bOD world\x1b]0;title\x07\r"]).as_deref(),
        Some("hello world")
    );
    assert_eq!(
        capture(&[b"\x1b[200~first line\nsecond\x1b[201~\r"]).as_deref(),
        Some("first line second")
    );
}

#[test]
fn capture_stops_after_title_and_gives_up_after_many_rejected_lines() {
    let mut cap = InputTitleCapture::default();
    assert_eq!(cap.feed(b"deploy it\r").as_deref(), Some("deploy it"));
    assert!(cap.is_done());
    assert_eq!(cap.feed(b"another\r"), None);

    let mut noisy = InputTitleCapture::default();
    for _ in 0..8 {
        assert_eq!(noisy.feed(b"1\r"), None);
    }
    assert!(noisy.is_done());
    assert_eq!(noisy.feed(b"late title\r"), None);
}

#[test]
fn record_title_prefers_name_then_auto_then_task_then_imported_then_fallback() {
    let registry = AgentRegistry::builtin();
    let mut rec = record(None, AgentKind::Claude, "/work/wells");
    assert_eq!(record_title(&rec, &registry, None), "Claude Code · wells");
    assert_eq!(
        record_title(&rec, &registry, Some("from transcript")),
        "from transcript"
    );
    rec.meta.task_summary = Some("review F75".into());
    assert_eq!(record_title(&rec, &registry, Some("x y")), "review F75");
    rec.auto_title = Some("fix revive".into());
    assert_eq!(record_title(&rec, &registry, None), "fix revive");
    rec.name = Some("lead".into());
    assert_eq!(record_title(&rec, &registry, None), "lead");
}

#[test]
fn fallback_title_uses_worktree_folder_and_shell_name() {
    let registry = AgentRegistry::builtin();
    let mut rec = record(None, AgentKind::Shell, "/work/wells");
    rec.meta.worktree_path = Some("/work/wells/.worktrees/f75".into());
    let title = fallback_title(&rec, &registry);
    assert!(title.ends_with(" · f75"), "{title}");
    let root = record(Some("  "), AgentKind::Shell, "/");
    assert!(fallback_title(&root, &registry).ends_with(" · ~"));
}

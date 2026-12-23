use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use wells_protocol::{AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionMeta};
use wells_test_harness::{FixtureSession, TestSandbox, write_claude_session, write_codex_session};

use super::*;
use crate::adapters::AgentRegistry;
use crate::persist::{AuditEntry, AuditKind, SessionRecord};

fn sandbox() -> TestSandbox {
    TestSandbox::new().expect("sandbox")
}

fn lines(lines: &[&str]) -> Vec<u8> {
    let mut out = lines.join("\n").into_bytes();
    out.push(b'\n');
    out
}

#[test]
fn claude_lines_give_ids_cwd_model_and_skip_damaged_or_meta_lines() {
    let bytes = lines(&[
        r#"{"type":"user","isMeta":true,"sessionId":"c-1","cwd":"/w/app","timestamp":"2026-01-02T03:04:05.000Z","message":{"role":"user","content":"Caveat: ignore"}}"#,
        r#"{"type":"user","sessionId":"c-1","cwd":"/w/app","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
        "not json at all",
        r#"{"type":"user","sessionId":"c-1","timestamp":"2026-01-02T03:04:07Z","message":{"role":"user","content":[{"type":"text","text":"Fix the login bug"}]}}"#,
        r#"{"type":"assistant","timestamp":"2026-01-02T03:05:00Z","message":{"role":"assistant","model":"claude-x","content":[{"type":"tool_use","name":"Bash"},{"type":"text","text":"On it"}]}}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"ok"}]}}"#,
        r#"{"type":"file-history-snapshot","snapshot":{}}"#,
        r#"["array line"]"#,
    ]);
    let t = parse_transcript(Provider::Claude, &bytes, true, 10);
    assert_eq!(t.format, "claude-jsonl");
    assert_eq!(t.session_id.as_deref(), Some("c-1"));
    assert_eq!(t.cwd.as_deref(), Some("/w/app"));
    assert_eq!(t.model.as_deref(), Some("claude-x"));
    assert_eq!(t.first_prompt.as_deref(), Some("Fix the login bug"));
    assert_eq!(t.messages.len(), 2);
    assert_eq!(t.messages[1].text, "On it");
    assert_eq!((t.recognized, t.skipped), (6, 2));
    assert_eq!(t.started_at_ms, parse_rfc3339_ms("2026-01-02T03:04:05Z"));
    assert_eq!(t.last_at_ms, parse_rfc3339_ms("2026-01-02T03:05:00Z"));
}

#[test]
fn claude_summary_wins_as_title_and_a_cut_head_drops_the_partial_line() {
    let mut bytes = lines(&[
        r#"{"type":"summary","summary":"Refactor auth","leafUuid":"x"}"#,
        r#"{"type":"user","sessionId":"c-2","message":{"role":"user","content":"hello"}}"#,
    ]);
    bytes.extend_from_slice(br#"{"type":"user","message":{"role":"user","content":"cut of"#);
    let t = parse_transcript(Provider::Claude, &bytes, false, 10);
    assert_eq!(t.summary.as_deref(), Some("Refactor auth"));
    assert_eq!(t.skipped, 0, "the partial last line is not counted");
    assert_eq!(t.messages.len(), 1);
}

#[test]
fn codex_wrapped_rollouts_read_meta_turn_context_and_ignore_context_blocks() {
    let root = sandbox();
    let path = write_codex_session(
        root.root_dir(),
        &FixtureSession::new(
            "0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b",
            "/w/api",
            "Add retries",
        ),
    )
    .expect("fixture");
    let bytes = fs::read(&path).expect("read");
    let t = parse_transcript(Provider::Codex, &bytes, true, 10);
    assert_eq!(t.format, "codex-jsonl-v2");
    assert_eq!(
        t.session_id.as_deref(),
        Some("0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b")
    );
    assert_eq!(t.cwd.as_deref(), Some("/w/api"));
    assert_eq!(t.model.as_deref(), Some("codex-fixture-1"));
    assert_eq!(t.first_prompt.as_deref(), Some("Add retries"));
    let roles: Vec<&str> = t.messages.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(roles, ["user", "assistant"], "event_msg does not duplicate");
}

#[test]
fn codex_v1_rollouts_and_legacy_json_documents_are_understood() {
    let v1 = lines(&[
        r#"{"id":"abc-1","timestamp":"2025-05-07T17:24:21.123Z","instructions":null}"#,
        r#"{"record_type":"state"}"#,
        r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/old/repo</cwd>\n</environment_context>"}]}"#,
        r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"Write docs"}]}"#,
        r#"{"type":"function_call","name":"shell","arguments":"{}"}"#,
    ]);
    let t = parse_transcript(Provider::Codex, &v1, true, 10);
    assert_eq!(t.format, "codex-jsonl-v1");
    assert_eq!(t.session_id.as_deref(), Some("abc-1"));
    assert_eq!(t.cwd.as_deref(), Some("/old/repo"));
    assert_eq!(t.first_prompt.as_deref(), Some("Write docs"));
    assert_eq!(t.skipped, 0);
    let legacy = br#"{"session":{"id":"leg-1","timestamp":"2025-04-01T00:00:00Z"},
        "items":[{"type":"message","role":"user","content":[{"type":"input_text","text":"Old prompt"}]}]}"#;
    let t = parse_transcript(Provider::Codex, legacy, true, 10);
    assert_eq!(t.format, "codex-json-legacy");
    assert_eq!(t.session_id.as_deref(), Some("leg-1"));
    assert_eq!(t.first_prompt.as_deref(), Some("Old prompt"));
    let unknown = lines(&[r#"{"hello":"world"}"#, "garbage"]);
    let t = parse_transcript(Provider::Codex, &unknown, true, 10);
    assert_eq!((t.recognized, t.skipped), (0, 2));
}

#[test]
fn rfc3339_timestamps_with_fractions_and_offsets() {
    assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1500));
    assert_eq!(
        parse_rfc3339_ms("2000-03-01T00:00:00Z"),
        Some(951_868_800_000)
    );
    assert_eq!(
        parse_rfc3339_ms("2026-12-20T08:00:00+08:00"),
        parse_rfc3339_ms("2026-12-20T00:00:00Z")
    );
    for bad in [
        "",
        "2026-13-01T00:00:00Z",
        "yesterday",
        "2026-01-01T25:00:00Z",
    ] {
        assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn redaction_masks_keys_tokens_and_assignments_but_keeps_prose() {
    let cases = [
        (
            "key sk-ant-api03-abcdefghijklmnop1234 end",
            "key [REDACTED] end",
        ),
        ("ghp_abcdefghijklmnopqrstuvwxyz0123", "[REDACTED]"),
        ("AKIAABCDEFGHIJKLMNOP", "[REDACTED]"),
        (
            "Authorization: Bearer abc.def-ghi_jkl012",
            "Authorization: Bearer [REDACTED]",
        ),
        ("password=hunter2 next", "password=[REDACTED] next"),
        (r#"{"api_key": "s3cr3t"}"#, r#"{"api_key": [REDACTED]}"#),
        ("DB_PASSWORD: 'x y'", "DB_PASSWORD: [REDACTED]"),
        (
            "GITHUB_TOKEN=gho_abcdefghijklmnopqrstuvwxyz",
            "GITHUB_TOKEN=[REDACTED]",
        ),
    ];
    for (input, want) in cases {
        assert_eq!(redact_secrets(input), want, "{input}");
    }
    let key = "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY-----";
    assert_eq!(redact_secrets(key), "[REDACTED PRIVATE KEY]");
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N";
    assert_eq!(redact_secrets(jwt), "[REDACTED]");
    let prose = "Fix the login form and run cargo test in /w/app";
    assert_eq!(redact_secrets(prose), prose);
}

#[test]
fn roots_default_to_home_and_follow_env_overrides() {
    let env = BTreeMap::from([("HOME", "/Users/tester")]);
    let roots = HistoryRoots::resolve_with_env(|k| env.get(k).map(|v| (*v).to_owned()));
    assert_eq!(
        roots.claude,
        PathBuf::from("/Users/tester/.claude/projects")
    );
    assert_eq!(roots.codex, PathBuf::from("/Users/tester/.codex/sessions"));
    let env = BTreeMap::from([
        ("HOME", "/Users/tester"),
        (ENV_CLAUDE_HISTORY_DIR, "/fx/claude"),
        (ENV_CODEX_HISTORY_DIR, "/fx/codex"),
    ]);
    let roots = HistoryRoots::resolve_with_env(|k| env.get(k).map(|v| (*v).to_owned()));
    assert_eq!(roots.root(Provider::Claude), Path::new("/fx/claude"));
    assert_eq!(roots.root(Provider::Codex), Path::new("/fx/codex"));
    assert_eq!(Provider::parse("Claude-Code"), Ok(Provider::Claude));
    assert!(Provider::parse("gemini").is_err());
}

struct Fx {
    sandbox: TestSandbox,
    roots: HistoryRoots,
}

impl Fx {
    fn new() -> Self {
        let sandbox = sandbox();
        let roots = HistoryRoots::under(&sandbox.root_dir().join("providers"));
        let claude = FixtureSession::new("c-11", "/w/app", "Fix login token=abc123");
        write_claude_session(&roots.claude, &claude).expect("claude");
        let codex = FixtureSession::new("0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b", "/w/api", "Retry");
        write_codex_session(&roots.codex, &codex).expect("codex");
        Self { sandbox, roots }
    }

    fn state(&self) -> &Path {
        self.sandbox.state_dir()
    }

    fn snapshot(&self) -> Vec<(PathBuf, u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![self.roots.claude.parent().expect("parent").to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).expect("dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let meta = fs::metadata(&path).expect("meta");
                    out.push((path.clone(), meta.len(), fs::read(&path).expect("read")));
                }
            }
        }
        out.sort();
        out
    }
}

#[test]
fn nothing_is_read_until_a_source_is_enabled_and_scans_never_write_provider_dirs() {
    let fx = Fx::new();
    let before = fx.snapshot();
    let report = rescan_enabled(fx.state(), &fx.roots, 10).expect("scan");
    assert!(report.scans.is_empty(), "no source is enabled by default");
    assert!(report.index.entries.is_empty());
    set_source_enabled(fx.state(), Provider::Claude, true).expect("enable");
    let report = rescan_enabled(fx.state(), &fx.roots, 11).expect("scan");
    assert_eq!(report.scans.len(), 1);
    let entry = &report.index.entries[0];
    assert_eq!(
        (entry.provider, entry.session_id.as_str()),
        (Provider::Claude, "c-11")
    );
    assert_eq!(entry.cwd.as_deref(), Some("/w/app"));
    assert_eq!(entry.title.as_deref(), Some("Fix login token=[REDACTED]"));
    assert_eq!(entry.status, ParseStatus::Ok);
    let stored = fs::read_to_string(index_path(fx.state())).expect("index");
    assert!(
        !stored.contains("Done."),
        "the index holds no transcript text"
    );
    assert!(!stored.contains("abc123"));
    set_source_enabled(fx.state(), Provider::Codex, true).expect("enable");
    let again = rescan_enabled(fx.state(), &fx.roots, 12).expect("scan");
    assert_eq!(again.index.entries.len(), 2);
    let claude_scan = again.scans.iter().find(|s| s.provider == Provider::Claude);
    assert_eq!(
        claude_scan.map(|s| s.files_read),
        Some(0),
        "unchanged files are not reread"
    );
    let _ = load_preview(&again.index.entries[0], PREVIEW_LIMITS);
    assert_eq!(
        fx.snapshot(),
        before,
        "provider directories are never modified"
    );
}

#[test]
fn disabling_drops_a_source_and_forget_removes_the_index() {
    let fx = Fx::new();
    for provider in Provider::ALL {
        set_source_enabled(fx.state(), provider, true).expect("enable");
    }
    rescan_enabled(fx.state(), &fx.roots, 1).expect("scan");
    let index = set_source_enabled(fx.state(), Provider::Codex, false).expect("disable");
    assert!(index.entries.iter().all(|e| e.provider == Provider::Claude));
    assert!(!index.enabled(Provider::Codex));
    assert_eq!(forget_index(fx.state()), Ok(true));
    assert!(!index_path(fx.state()).exists());
    assert_eq!(
        load_index(fx.state()).index,
        ProviderHistoryIndex::default()
    );
    assert_eq!(forget_index(fx.state()), Ok(false));
}

#[test]
fn scans_respect_layout_depth_symlinks_missing_roots_and_bad_files() {
    let fx = Fx::new();
    fs::write(fx.roots.claude.join("stray.jsonl"), "{}\n").expect("stray");
    let deep = fx
        .roots
        .claude
        .join("-w-app")
        .join("c-11")
        .join("subagents");
    fs::create_dir_all(&deep).expect("deep");
    fs::write(deep.join("agent.jsonl"), "{}\n").expect("deep");
    let elsewhere = fx.sandbox.root_dir().join("elsewhere");
    write_claude_session(&elsewhere, &FixtureSession::new("c-out", "/x", "out")).expect("out");
    std::os::unix::fs::symlink(elsewhere.join("-x"), fx.roots.claude.join("-link")).expect("ln");
    fs::write(
        fx.roots.claude.join("-w-app").join("broken.jsonl"),
        "garbage\n",
    )
    .expect("bad");
    let scan = scan_source(Provider::Claude, &fx.roots.claude, &[]);
    let mut ids: Vec<&str> = scan.entries.iter().map(|e| e.session_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["broken", "c-11"]);
    let broken = scan
        .entries
        .iter()
        .find(|e| e.session_id == "broken")
        .expect("broken");
    assert_eq!(broken.status, ParseStatus::Unrecognized);
    assert!(broken.status.note().is_some());
    let missing = scan_source(Provider::Codex, &fx.sandbox.root_dir().join("nope"), &[]);
    assert!(missing.root_missing && missing.entries.is_empty());
}

#[test]
fn a_corrupt_or_future_index_is_moved_aside_with_a_warning() {
    let fx = Fx::new();
    fs::write(index_path(fx.state()), "{ not json").expect("write");
    let loaded = load_index(fx.state());
    assert!(
        loaded
            .warning
            .as_deref()
            .is_some_and(|w| w.contains(".corrupt"))
    );
    assert!(fx.state().join("provider_history.json.corrupt").exists());
    fs::write(index_path(fx.state()), r#"{"version":99}"#).expect("write");
    let loaded = load_index(fx.state());
    assert!(
        loaded
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("version 99"))
    );
    assert_eq!(loaded.index, ProviderHistoryIndex::default());
}

#[test]
fn previews_are_bounded_redacted_and_explain_missing_or_changed_files() {
    let fx = Fx::new();
    let long = format!("password=hunter2 {}", "x".repeat(2000));
    let path = write_claude_session(
        &fx.roots.claude,
        &FixtureSession {
            reply: &long,
            ..FixtureSession::new(
                "c-long",
                "/w/app",
                "Show ghp_abcdefghijklmnopqrstuvwxyz0123",
            )
        },
    )
    .expect("fixture");
    let entry = scan_source(Provider::Claude, &fx.roots.claude, &[])
        .entries
        .into_iter()
        .find(|e| e.session_id == "c-long")
        .expect("entry");
    let preview = load_preview(&entry, PREVIEW_LIMITS);
    assert_eq!(preview.messages[0].text, "Show [REDACTED]");
    assert!(
        preview.messages[1]
            .text
            .starts_with("password=[REDACTED] x")
    );
    assert_eq!(
        preview.messages[1].text.chars().count(),
        PREVIEW_LIMITS.chars_per_message
    );
    assert!(preview.truncated && preview.notes.is_empty());
    fs::write(
        &path,
        format!("{}\n", fs::read_to_string(&path).expect("r")),
    )
    .expect("grow");
    assert!(
        load_preview(&entry, PREVIEW_LIMITS)
            .notes
            .iter()
            .any(|n| n.contains("changed"))
    );
    fs::remove_file(&path).expect("rm");
    let gone = load_preview(&entry, PREVIEW_LIMITS);
    assert!(gone.missing && gone.notes[0].contains("missing"));
}

fn record(id: &str, kind: AgentKind, hash: Option<&str>, cwd: &str, at: u64) -> SessionRecord {
    SessionRecord {
        schema_version: 1,
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-name")),
        labels: BTreeMap::new(),
        command: vec![kind.to_string()],
        cwd: cwd.to_owned(),
        daemon_pid: None,
        created_at_ms: at,
        process: ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: at + 5,
        },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: at,
            attention: None,
        },
        meta: SessionMeta {
            agent_kind: Some(kind),
            agent_session_hash: hash.map(str::to_owned),
            ..SessionMeta::default()
        },
        last_resume_command: None,
        removed_at_ms: None,
        auto_title: None,
        events: vec![AuditEntry {
            timestamp_ms: at + 7,
            kind: AuditKind::Spawned { pid: None },
        }],
        dropped_events: 0,
    }
}

fn imported(provider: Provider, id: &str, cwd: &str, at: u64) -> ImportedSession {
    ImportedSession {
        provider,
        session_id: id.to_owned(),
        path: PathBuf::from(format!("/fx/{id}.jsonl")),
        title: Some(format!("{id} prompt")),
        cwd: Some(cwd.to_owned()),
        model: Some("m-1".to_owned()),
        started_at_ms: Some(at),
        last_activity_ms: at,
        size: 1,
        mtime_ms: at,
        format: "claude-jsonl".to_owned(),
        status: ParseStatus::Ok,
    }
}

fn assert_filters(rows: &[HistoryRow]) {
    let filter = |source, provider, folder: Option<&str>, query: &str| HistoryFilter {
        source,
        provider,
        folder: folder.map_or(FolderFilter::Any, |f| FolderFilter::Under(f.to_owned())),
        query: query.to_owned(),
    };
    let count = |f: HistoryFilter| filter_rows(rows, &f).len();
    assert_eq!(count(filter(SourceFilter::Wells, None, None, "")), 3);
    assert_eq!(count(filter(SourceFilter::Imported, None, None, "")), 3);
    assert_eq!(
        count(filter(SourceFilter::All, Some(Provider::Codex), None, "")),
        2
    );
    assert_eq!(
        count(filter(SourceFilter::All, None, Some("/w/app/"), "")),
        3
    );
    assert_eq!(count(filter(SourceFilter::All, None, Some("/w/ap"), "")), 0);
    assert_eq!(
        count(filter(SourceFilter::All, None, None, "SOLO PROMPT")),
        1
    );
    assert_eq!(count(filter(SourceFilter::All, None, None, "w2-name")), 1);
}

#[test]
fn merge_dedupes_on_provider_and_original_id_and_sorts_by_last_activity() {
    let records = vec![
        record("w1", AgentKind::Claude, Some("conv-1"), "/w/app", 100),
        record("w2", AgentKind::Claude, Some(" conv-1 "), "/w/app", 300),
        record("w3", AgentKind::Shell, Some("conv-9"), "/w/app", 50),
        record("w4", AgentKind::Codex, None, "/w/api", 10),
    ];
    let entries = vec![
        imported(Provider::Claude, "conv-1", "/w/app", 200),
        imported(Provider::Codex, "conv-1", "/w/api", 900),
        imported(Provider::Claude, "solo", "/w/app/sub", 150),
    ];
    let rows = merge_rows(&records, &entries, &AgentRegistry::builtin());
    let handles: Vec<String> = rows.iter().map(HistoryRow::handle).collect();
    assert_eq!(
        handles,
        [
            "codex:conv-1",
            "claude:conv-1",
            "claude:solo",
            "wells:w3",
            "wells:w4"
        ]
    );
    let both = &rows[1];
    assert_eq!(both.badges(), ["Wells", "Claude Code"]);
    let wells = both.wells.as_ref().expect("wells");
    assert_eq!((wells.session_id.as_str(), wells.records), ("w2", 2));
    assert_eq!(both.last_activity_ms, 307);
    assert_filters(&rows);
}

#[test]
fn resume_lines_quote_folders_and_use_each_adapters_resume_flag() {
    let registry = AgentRegistry::builtin();
    let claude = resume_argv(&registry, &AgentKind::Claude, "c-1").expect("claude");
    assert_eq!(claude, ["claude", "--resume", "c-1"]);
    let codex = resume_argv(&registry, &AgentKind::Codex, "x-2").expect("codex");
    assert_eq!(
        resume_shell_line(Some("/w/my app"), &codex),
        "cd '/w/my app' && codex resume x-2"
    );
    assert_eq!(
        resume_shell_line(Some("/it's"), &claude),
        r"cd '/it'\''s' && claude --resume c-1"
    );
    assert_eq!(resume_shell_line(None, &claude), "claude --resume c-1");
    assert_eq!(resume_argv(&registry, &AgentKind::Shell, "x"), None);
    assert_eq!(resume_argv(&registry, &AgentKind::Claude, " "), None);
    assert_eq!(format_utc_minutes(0), "1970-01-01 00:00Z");
    let ms = parse_rfc3339_ms("2026-12-20T13:45:59Z").expect("ms");
    assert_eq!(format_utc_minutes(ms), "2026-12-20 13:45Z");
}

#[test]
fn merged_titles_use_auto_title_then_imported_prompt_then_agent_and_folder() {
    let mut auto = record("w1", AgentKind::Claude, Some("conv-a"), "/w/app", 10);
    auto.name = None;
    auto.auto_title = Some("fix revive".into());
    let mut unnamed = record("w2", AgentKind::Claude, Some("conv-b"), "/w/app", 20);
    unnamed.name = None;
    let mut shell = record("w3", AgentKind::Shell, None, "/w/api", 30);
    shell.name = None;
    let entries = vec![
        imported(Provider::Claude, "conv-a", "/w/app", 11),
        imported(Provider::Claude, "conv-b", "/w/app", 21),
    ];
    let rows = merge_rows(&[auto, unnamed, shell], &entries, &AgentRegistry::builtin());
    let title = |handle: &str| {
        rows.iter()
            .find(|row| row.handle() == handle)
            .map(|row| row.title.clone())
            .expect(handle)
    };
    assert_eq!(title("claude:conv-a"), "fix revive");
    assert_eq!(title("claude:conv-b"), "conv-b prompt");
    assert!(title("wells:w3").ends_with(" · api"));
    let query = HistoryFilter {
        query: "FIX REVIVE".into(),
        ..HistoryFilter::default()
    };
    assert_eq!(filter_rows(&rows, &query).len(), 1);
}

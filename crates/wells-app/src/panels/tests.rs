use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta,
};
use wells_test_harness::TestSandbox;

use super::*;
use crate::layout::SplitAxis;
use crate::layout_profiles::{
    BUILTIN_PANEL_IDS, DockSlot, LayoutProfiles, PANEL_INBOX, PANEL_OUTPUT, PanelRegistry,
    PanelSpec,
};
use crate::remote::SessionKey;
use crate::state::AppState;

fn session(id: &str, name: &str, state: AgentState, updated: u64) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(name.to_owned()),
        labels: BTreeMap::new(),
        command: vec!["sh".to_owned()],
        cwd: "/tmp".to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process: ProcessState::Running { pid: 10 },
        status: AgentStatus {
            state,
            app: None,
            message: None,
            updated_at_ms: updated,
            attention: None,
        },
        meta: SessionMeta {
            team_name: Some("Alpha".to_owned()),
            ..SessionMeta::default()
        },
    }
}

fn exited(mut info: SessionInfo) -> SessionInfo {
    info.process = ProcessState::Exited {
        exit_code: Some(0),
        signal: None,
        exited_at_ms: 5,
    };
    info
}

fn draft(kind: InboxKind, key: &str, title: &str) -> InboxDraft {
    InboxDraft {
        kind,
        source: "test".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        target: InboxTarget::Session {
            id: key.to_owned(),
            machine: None,
        },
        dedupe_key: key.to_owned(),
    }
}

#[test]
fn space_tree_lists_spaces_tabs_panes_and_remote_machine_state() {
    let mut state = AppState::default();
    let first = state.layout.focused_pane_id();
    state
        .layout
        .assign_session_to_pane(first, Some("s1".into()));
    let second = state.layout.split_focused(SplitAxis::Horizontal);
    state
        .layout
        .assign_session_to_pane(second, Some("gone".into()));
    let _ = state.layout.new_tab(Some("Logs".to_owned()));
    let _ = state
        .layout
        .create_space("GPU".to_owned(), Some("gpu".to_owned()), None);
    state.sessions = vec![session("s1", "builder", AgentState::Working, 1)];
    let machines = BTreeMap::from([("gpu".to_owned(), "Connected".to_owned())]);

    let tree = build_space_tree(&state, &machines);
    assert_eq!(tree.len(), 2);
    let local = &tree[0];
    assert!(!local.active, "creating a Space selects it");
    assert_eq!(local.tabs.len(), 2);
    let tab = &local.tabs[0];
    assert_eq!(tab.panes.len(), 2);
    assert_eq!(tab.panes[0].label, "builder");
    assert_eq!(tab.panes[0].phase, Some(AgentPhase::Working));
    assert!(tab.panes[1].missing && tab.panes[1].phase.is_none());
    assert_eq!(local.tabs[1].title, "Logs");
    assert_eq!(local.tabs[1].panes[0].label, "empty pane");
    assert_eq!(local.session_count(), 1);
    let remote = &tree[1];
    assert!(remote.active);
    assert_eq!(remote.machine.as_deref(), Some("gpu"));
    assert_eq!(remote.machine_state.as_deref(), Some("Connected"));
    let offline = build_space_tree(&state, &BTreeMap::new());
    assert_eq!(offline[1].machine_state.as_deref(), Some("not connected"));
}

#[test]
fn agent_rows_sort_by_phase_unread_and_recency_and_filter() {
    let mut state = AppState {
        sessions: vec![
            exited(session("e", "old", AgentState::Done, 50)),
            session("i", "idle", AgentState::Idle, 40),
            session("w1", "w-old", AgentState::Working, 10),
            session("w2", "w-new", AgentState::Working, 30),
            session("b", "blocked", AgentState::Blocked, 5),
            session("x", "error", AgentState::Error, 1),
        ],
        ..AppState::default()
    };
    let pane = state.layout.focused_pane_id();
    state.layout.assign_session_to_pane(pane, Some("w1".into()));
    let rows = build_agent_rows(&state, AgentListFilter::All);
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["blocked", "error", "w-new", "w-old", "idle", "old"]);
    assert!(rows[3].mounted && !rows[2].mounted);
    assert_eq!(rows[0].team.as_deref(), Some("Alpha"));
    assert_eq!(rows[5].phase, AgentPhase::Exited);

    let active = build_agent_rows(&state, AgentListFilter::Active);
    assert_eq!(active.len(), 5);
    let needs = build_agent_rows(&state, AgentListFilter::NeedsYou);
    assert_eq!(needs.len(), 2);
    assert_eq!(AgentListFilter::NeedsYou.next(), AgentListFilter::All);
    assert!(build_agent_rows(&AppState::default(), AgentListFilter::All).is_empty());
}

#[test]
fn porcelain_parsing_handles_branch_renames_untracked_and_caps() {
    let raw = b"## main...origin/main [ahead 2]\0 M src/lib.rs\0R  new name.rs\0old name.rs\0?? notes/\0A  added.rs\0";
    let changes = parse_porcelain_z(raw, 10, true);
    assert_eq!(changes.branch.as_deref(), Some("main"));
    assert_eq!(changes.total, 4);
    assert_eq!(changes.files[0].code, " M");
    assert_eq!(changes.files[1].path, "new name.rs");
    assert_eq!(changes.files[1].orig_path.as_deref(), Some("old name.rs"));
    assert!(changes.files[2].is_untracked());
    assert_eq!(changes.files[3].path, "added.rs");

    let capped = parse_porcelain_z(raw, 2, false);
    assert_eq!(
        (capped.files.len(), capped.total, capped.hidden()),
        (2, 4, 2)
    );
    assert!(!capped.complete);

    assert_eq!(
        parse_branch_header("## No commits yet on trunk").as_deref(),
        Some("trunk")
    );
    assert_eq!(
        parse_branch_header("## HEAD (no branch)").as_deref(),
        Some("HEAD (detached)")
    );
    assert_eq!(
        parse_branch_header("## feature/x").as_deref(),
        Some("feature/x")
    );
    assert_eq!(parse_branch_header("garbage"), None);
    let clean = parse_porcelain_z(b"## main\0", 10, true);
    assert!(clean.files.is_empty() && clean.total == 0);
    let junk = parse_porcelain_z(b"## main\0x\0", 10, true);
    assert_eq!(junk.total, 0);
}

#[test]
fn huge_porcelain_output_keeps_only_the_cap() {
    let mut raw = b"## main\0".to_vec();
    for i in 0..20_000 {
        raw.extend_from_slice(format!("?? file-{i}.txt\0").as_bytes());
    }
    let started = Instant::now();
    let changes = parse_porcelain_z(&raw, GIT_MAX_FILES, true);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(changes.files.len(), GIT_MAX_FILES);
    assert_eq!(changes.hidden(), 20_000 - GIT_MAX_FILES);
}

fn fake_git(dir: &Path, script: &str) -> GitLoadOptions {
    let path = dir.join("fake-git");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("script");
    let mut perms = fs::metadata(&path).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    GitLoadOptions {
        program: path,
        timeout: Duration::from_secs(10),
        ..GitLoadOptions::default()
    }
}

#[test]
fn git_loader_reports_missing_not_repo_timeout_failure_and_byte_cap() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir();
    let missing = load_git_changes(&root.join("nope"), &GitLoadOptions::default());
    assert!(matches!(missing, GitPanelState::Missing(_)), "{missing:?}");

    let not_repo = fake_git(root, "echo 'fatal: not a git repository' >&2; exit 128");
    let state = load_git_changes(root, &not_repo);
    assert!(matches!(state, GitPanelState::NotRepo(_)), "{state:?}");

    let mut slow = fake_git(root, "exec sleep 5");
    slow.timeout = Duration::from_millis(300);
    let started = Instant::now();
    let state = load_git_changes(root, &slow);
    assert!(matches!(state, GitPanelState::TimedOut { .. }), "{state:?}");
    assert!(started.elapsed() < Duration::from_secs(3));

    let broken = fake_git(root, "echo 'fatal: bad config' >&2; exit 2");
    let state = load_git_changes(root, &broken);
    assert_eq!(state, GitPanelState::Failed("fatal: bad config".to_owned()));

    let mut chatty = fake_git(
        root,
        "printf '## main\\000'; i=0; while [ $i -lt 400 ]; do printf '?? f%04d\\000' $i; i=$((i+1)); done",
    );
    chatty.max_bytes = 100;
    let GitPanelState::Changes { changes, .. } = load_git_changes(root, &chatty) else {
        panic!("expected changes");
    };
    assert!(!changes.complete);
    assert!(changes.total < 400);

    let absent = GitLoadOptions {
        program: root.join("no-such-git"),
        ..GitLoadOptions::default()
    };
    let state = load_git_changes(root, &absent);
    assert!(matches!(state, GitPanelState::Failed(ref m) if m.contains("not installed")));
}

#[test]
fn output_tail_is_bounded_and_clips_long_lines() {
    let content: String = (0..500).map(|i| format!("line {i}\n")).collect();
    let tail = tail_lines(&format!("{content}\n\n  \n"), 100, 50);
    assert_eq!(tail.lines.len(), 100);
    assert!(tail.truncated);
    assert_eq!(tail.lines.last().map(String::as_str), Some("line 499"));
    let long = tail_lines(&"x".repeat(80), 10, 20);
    assert_eq!(long.lines[0].chars().count(), 21);
    assert!(!long.truncated);
    assert!(tail_lines("", 10, 10).lines.is_empty());
}

#[test]
fn output_target_follows_focus_or_pin_and_reports_gone_sessions() {
    let mut state = AppState::default();
    assert_eq!(resolve_output_target(&state, None), OutputTarget::None);
    let pane = state.layout.focused_pane_id();
    state.layout.assign_session_to_pane(pane, Some("s1".into()));
    assert_eq!(
        resolve_output_target(&state, None),
        OutputTarget::Gone("s1".to_owned())
    );
    state.sessions = vec![
        session("s1", "one", AgentState::Idle, 1),
        exited(session("s2", "two", AgentState::Done, 1)),
    ];
    assert_eq!(resolve_output_target(&state, None).local_id(), Some("s1"));
    let pinned = SessionKey::local("s2");
    let OutputTarget::Local { exited, label, .. } = resolve_output_target(&state, Some(&pinned))
    else {
        panic!("pinned target");
    };
    assert!(exited);
    assert_eq!(label, "two");
    let remote = SessionKey::remote("gpu", "r1");
    assert_eq!(
        resolve_output_target(&state, Some(&remote)),
        OutputTarget::Remote(remote)
    );
}

#[test]
fn inbox_dedupes_unread_entries_orders_newest_first_and_tracks_read_state() {
    let mut inbox = Inbox::default();
    let a = inbox.push(draft(InboxKind::NeedsYou, "s1", "first"), 10);
    let b = inbox.push(draft(InboxKind::Done, "s2", "second"), 20);
    assert_eq!((a, b), (PushOutcome::Added(1), PushOutcome::Added(2)));
    let merged = inbox.push(draft(InboxKind::NeedsYou, "s1", "again"), 30);
    assert_eq!(merged, PushOutcome::Merged(1));
    let ids: Vec<u64> = inbox.entries().iter().map(|e| e.id).collect();
    assert_eq!(ids, [1, 2]);
    assert_eq!(
        inbox.get(1).map(|e| (e.count, e.title.as_str())),
        Some((2, "again"))
    );
    assert_eq!(inbox.unread_count(), 2);

    assert!(inbox.mark_read(1));
    assert!(!inbox.mark_read(1));
    assert!(!inbox.mark_read(99));
    let fresh = inbox.push(draft(InboxKind::NeedsYou, "s1", "third"), 40);
    assert_eq!(
        fresh,
        PushOutcome::Added(3),
        "read entries are never reopened"
    );
    let target = InboxTarget::Session {
        id: "s1".to_owned(),
        machine: None,
    };
    assert_eq!(inbox.mark_target_read(&target), 1);
    assert_eq!(inbox.mark_all_read(), 1);
    assert_eq!(inbox.unread_count(), 0);
    assert_eq!(inbox.clear(), 3);
    assert!(inbox.entries().is_empty());

    let noisy = inbox.push(draft(InboxKind::Warning, "w", "bad\u{1b}[31m\ntext"), 1);
    let PushOutcome::Added(id) = noisy else {
        panic!("added");
    };
    assert_eq!(
        inbox.get(id).map(|e| e.title.as_str()),
        Some("bad [31m text")
    );
}

#[test]
fn inbox_cap_evicts_oldest_read_entries_first() {
    let mut inbox = Inbox::with_cap(3);
    for (i, key) in ["a", "b", "c"].iter().enumerate() {
        inbox.push(draft(InboxKind::Info, key, key), i as u64);
    }
    inbox.mark_read(2);
    inbox.push(draft(InboxKind::Info, "d", "d"), 9);
    let keys: Vec<&str> = inbox
        .entries()
        .iter()
        .map(|e| e.dedupe_key.as_str())
        .collect();
    assert_eq!(keys, ["d", "c", "a"]);
    inbox.push(draft(InboxKind::Info, "e", "e"), 10);
    let keys: Vec<&str> = inbox
        .entries()
        .iter()
        .map(|e| e.dedupe_key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["e", "d", "c"],
        "oldest unread goes when nothing is read"
    );
}

#[test]
fn inbox_persistence_round_trips_and_recovers_from_bad_files() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let path = inbox_path(sandbox.state_dir());
    let empty = load_inbox(&path);
    assert!(empty.inbox.entries().is_empty() && empty.warning.is_none());

    let mut inbox = Inbox::default();
    inbox.push(draft(InboxKind::NeedsYou, "s1", "one"), 1);
    inbox.push(draft(InboxKind::Error, "s2", "two"), 2);
    inbox.mark_read(1);
    save_inbox(&path, &inbox).expect("save");
    let loaded = load_inbox(&path);
    assert_eq!(loaded.inbox, inbox);
    assert_eq!(loaded.inbox.unread_count(), 1);
    let leftovers: Vec<_> = fs::read_dir(sandbox.state_dir())
        .expect("dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());

    for bad in ["{ nope", r#"{"version":9,"entries":[]}"#] {
        fs::write(&path, bad).expect("write bad");
        let recovered = load_inbox(&path);
        assert!(recovered.inbox.entries().is_empty());
        let warning = recovered.warning.expect("warning");
        assert!(warning.contains("inbox reset"), "{warning}");
        assert!(path.with_file_name("inbox.json.corrupt").exists());
        assert!(!path.exists());
    }
    fs::write(&path, vec![b' '; INBOX_MAX_FILE_BYTES as usize + 1]).expect("big");
    assert!(
        load_inbox(&path)
            .warning
            .expect("too big")
            .contains("larger")
    );

    let writer = InboxWriter::spawn(path.clone());
    writer.save(&inbox).expect("queue");
    writer.flush().expect("flush");
    assert_eq!(load_inbox(&path).inbox, inbox);
    let blocked = InboxWriter::spawn(sandbox.state_dir().join("inbox.json/child.json"));
    fs::create_dir_all(sandbox.state_dir().join("inbox.json")).ok();
    blocked.save(&inbox).expect("queue");
    assert!(blocked.flush().is_err(), "write failures surface on flush");
}

#[test]
fn locating_targets_reports_entries_that_are_no_longer_available() {
    let state = AppState {
        sessions: vec![session("s1", "one", AgentState::Idle, 1)],
        ..AppState::default()
    };
    let panels = PanelRegistry::with_builtins();
    let live = InboxTarget::Session {
        id: "s1".to_owned(),
        machine: None,
    };
    assert_eq!(
        locate_target(&live, &state, &panels),
        Located::Session(SessionKey::local("s1"))
    );
    let gone = InboxTarget::Session {
        id: "zz".to_owned(),
        machine: Some("gpu".to_owned()),
    };
    let Located::Gone(message) = locate_target(&gone, &state, &panels) else {
        panic!("gone");
    };
    assert!(message.contains("gpu:zz") && message.contains("no longer available"));
    let space = InboxTarget::Space {
        id: state.layout.spaces[0].id.as_str().to_owned(),
    };
    assert_eq!(locate_target(&space, &state, &panels), Located::Space(0));
    let missing_space = InboxTarget::Space { id: "x".to_owned() };
    assert!(matches!(
        locate_target(&missing_space, &state, &panels),
        Located::Gone(_)
    ));
    let panel = InboxTarget::Panel {
        id: "ext:demo.main".to_owned(),
    };
    assert!(matches!(
        locate_target(&panel, &state, &panels),
        Located::Gone(_)
    ));
    let git = InboxTarget::Panel {
        id: PANEL_OUTPUT.to_owned(),
    };
    assert_eq!(
        locate_target(&git, &state, &panels),
        Located::Panel(PANEL_OUTPUT.to_owned())
    );
    assert_eq!(
        locate_target(&InboxTarget::None, &state, &panels),
        Located::Nothing
    );
}

#[test]
fn panel_lifecycle_register_show_hide_unregister_and_reregister() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let mut profiles = LayoutProfiles::load(Some(sandbox.root_dir().join("layouts")), None);
    for id in BUILTIN_PANEL_IDS {
        assert!(profiles.registry().get(id).is_some(), "{id}");
        assert!(profiles.unregister_panel(id).is_err(), "{id} is built in");
    }
    let shown = profiles.toggle_panel(PANEL_INBOX, None).expect("show");
    assert_eq!(shown.reveal, Some(DockSlot::Right));
    assert_eq!(profiles.active().docks.right.panels, ["inspector", "inbox"]);
    profiles
        .toggle_panel(PANEL_OUTPUT, Some(DockSlot::Right))
        .expect("show output");
    assert_eq!(
        profiles.active().docks.right.panels,
        ["inspector", "inbox", "output"],
        "stack keeps insertion order"
    );
    profiles.toggle_panel(PANEL_INBOX, None).expect("hide");
    assert!(!profiles.active().docks.right.has_panel(PANEL_INBOX));

    let spec = PanelSpec::new("ext:demo.main", "Demo", &[DockSlot::Left]);
    profiles.register_panel(spec.clone()).expect("register");
    assert!(profiles.register_panel(spec.clone()).is_err());
    profiles
        .toggle_panel("ext:demo.main", None)
        .expect("show ext");
    profiles
        .unregister_panel("ext:demo.main")
        .expect("unregister");
    assert!(profiles.active().docks.left.has_panel("ext:demo.main"));
    assert!(profiles.toggle_panel("ext:demo.main", None).is_err());
    profiles.register_panel(spec).expect("re-register");
    profiles
        .toggle_panel("ext:demo.main", None)
        .expect("hide ext");
    assert!(!profiles.active().docks.left.has_panel("ext:demo.main"));

    profiles
        .toggle_panel(PANEL_OUTPUT, Some(DockSlot::Bottom))
        .expect("move");
    assert!(profiles.active().docks.bottom.has_panel(PANEL_OUTPUT));
    profiles.resize(DockSlot::Bottom, 100.0).expect("resize");
    let hidden = profiles.show_dock(DockSlot::Bottom).expect("noop");
    assert!(hidden.message.contains("visible"));
}

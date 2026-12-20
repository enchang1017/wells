use std::collections::BTreeMap;
use std::fs;

use wells_core::AgentRegistry;
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId,
    SessionInfo, SessionMeta, TeamRole,
};
use wells_test_harness::{TestSandbox, write_script};

use super::*;
use crate::layout::{SplitAxis, WorkspaceLayout};

fn info(id: &str, kind: AgentKind, hash: Option<&str>, cwd: &str) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-name")),
        labels: BTreeMap::new(),
        command: vec![match kind {
            AgentKind::Shell => "/bin/zsh".to_owned(),
            _ => kind.to_string(),
        }],
        cwd: cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process: ProcessState::Running { pid: 7 },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta {
            agent_kind: Some(kind),
            agent_session_hash: hash.map(str::to_owned),
            ..SessionMeta::default()
        },
    }
}

fn exited(mut session: SessionInfo) -> SessionInfo {
    session.process = ProcessState::Exited {
        exit_code: None,
        signal: Some("SIGTERM".into()),
        exited_at_ms: 2,
    };
    session
}

fn ctx<'a>(
    live: &'a [SessionInfo],
    search_path: &'a str,
    registry: &'a AgentRegistry,
) -> RestoreContext<'a> {
    RestoreContext {
        machine: None,
        online: true,
        live,
        search_path,
        registry,
    }
}

fn entry(id: u64, closed_at_ms: u64) -> ClosedTab {
    ClosedTab {
        id,
        closed_at_ms,
        kind: ClosedKind::Tab,
        space_id: SpaceId::new("space-1"),
        machine: None,
        title: Some(format!("tab {id}")),
        root: SplitNode::Leaf {
            pane_id: PaneId(1),
            session_id: Some("s1".into()),
        },
        focused_pane: PaneId(1),
        zoomed_pane: None,
        sessions: Vec::new(),
    }
}

#[test]
fn stack_pops_in_reverse_close_order_and_caps_at_twenty() {
    let mut stack = ClosedTabStack::default();
    for n in 0..25 {
        stack.push(entry(0, n));
    }
    assert_eq!(stack.len(), CLOSED_TABS_CAP);
    assert_eq!(stack.recent().next().map(|e| e.closed_at_ms), Some(24));
    assert_eq!(stack.pop_latest().map(|e| e.closed_at_ms), Some(24));
    assert_eq!(stack.pop_latest().map(|e| e.closed_at_ms), Some(23));
    let oldest = stack.entries()[0].id;
    assert!(stack.take(oldest).is_some());
    assert!(stack.take(oldest).is_none());
    assert_eq!(stack.len(), CLOSED_TABS_CAP - 3);
}

#[test]
fn ids_stay_unique_after_reload() {
    let mut stack = ClosedTabStack::default();
    let first = stack.push(entry(0, 1));
    let mut reloaded = ClosedTabStack::from_entries(stack.entries().to_vec(), 0);
    let second = reloaded.push(entry(0, 2));
    assert_ne!(first, second);
}

#[test]
fn capture_tab_keeps_splits_focus_and_session_identity() {
    let mut layout = WorkspaceLayout::default();
    let first = layout.focused_pane_id();
    layout.assign_session_to_pane(first, Some("lead".into()));
    let second = layout.split_focused(SplitAxis::Horizontal);
    layout.assign_session_to_pane(second, Some("worker".into()));
    let mut lead = info("lead", AgentKind::Claude, Some("h-lead"), "/srv");
    lead.meta.team_id = Some("team-1".into());
    lead.meta.role = TeamRole::Lead;
    let worker = info("worker", AgentKind::Codex, None, "/srv");
    let sessions = [lead, worker];
    let space = layout.active_space().clone();
    let tab = layout.active_tab().clone();
    let captured = capture_tab(
        &tab,
        &space,
        |id| sessions.iter().find(|s| s.id.as_str() == id),
        9,
    )
    .expect("captured");
    assert_eq!(captured.root, tab.root);
    assert_eq!(captured.focused_pane, second);
    assert_eq!(captured.sessions.len(), 2);
    let lead = captured.session("lead").expect("lead");
    assert_eq!(lead.team_id.as_deref(), Some("team-1"));
    assert_eq!(lead.role, TeamRole::Lead);
    assert_eq!(lead.resume_hash(), Some("h-lead"));
    assert_eq!(captured.label(), "lead-name, worker-name");
}

#[test]
fn capture_skips_tabs_without_sessions() {
    let layout = WorkspaceLayout::default();
    let captured = capture_tab(layout.active_tab(), layout.active_space(), |_| None, 1);
    assert!(captured.is_none());
}

#[test]
fn live_session_is_reattached_never_respawned() {
    let registry = AgentRegistry::builtin();
    let closed = ClosedSession::from_info(&info("s1", AgentKind::Claude, Some("h1"), "/"));
    let live = [info("s1", AgentKind::Claude, Some("h1"), "/")];
    let plan = plan_session(&closed, &ctx(&live, "/usr/bin:/bin", &registry));
    assert_eq!(
        plan,
        PaneRestore::Reattach {
            session_id: "s1".into()
        }
    );
}

#[test]
fn a_running_copy_with_the_same_resume_id_is_reused() {
    let registry = AgentRegistry::builtin();
    let closed = ClosedSession::from_info(&info("old", AgentKind::Claude, Some("h1"), "/"));
    let live = [
        exited(info("old", AgentKind::Claude, Some("h1"), "/")),
        info("new", AgentKind::Claude, Some("h1"), "/"),
    ];
    let plan = plan_session(&closed, &ctx(&live, "/usr/bin:/bin", &registry));
    assert_eq!(
        plan,
        PaneRestore::Reattach {
            session_id: "new".into()
        }
    );
    let other_kind = [info("new", AgentKind::Codex, Some("h1"), "/")];
    assert!(matches!(
        plan_session(&closed, &ctx(&other_kind, "/nonexistent", &registry)),
        PaneRestore::Unavailable(_)
    ));
}

#[test]
fn exited_agent_resumes_with_the_fake_cli_in_the_same_folder_team_and_role() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = write_script(sandbox.bin_dir(), "claude", "exit 0").expect("fake claude");
    let search = format!("{}:/usr/bin:/bin", sandbox.bin_dir().display());
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let mut source = info("old", AgentKind::Claude, Some("abc-123"), &cwd);
    source.meta.team_id = Some("team-9".into());
    source.meta.team_name = Some("Crew".into());
    source.meta.role = TeamRole::Worker;
    source.meta.parent_session_id = Some(SessionId::new("lead-1"));
    let closed = ClosedSession::from_info(&source);
    let registry = AgentRegistry::builtin();
    let live = [exited(source)];
    let PaneRestore::Resume { params, replaces } =
        plan_session(&closed, &ctx(&live, &search, &registry))
    else {
        panic!("expected resume");
    };
    assert_eq!(replaces, "old");
    assert_eq!(params.command[0], fake.to_string_lossy());
    assert_eq!(params.command[1..], ["--resume", "abc-123"]);
    assert_eq!(params.cwd.as_deref(), Some(cwd.as_str()));
    assert_eq!(params.team_id.as_deref(), Some("team-9"));
    assert_eq!(params.role, Some(TeamRole::Worker));
    assert_eq!(
        params.parent_session_id.as_ref().map(SessionId::as_str),
        Some("lead-1")
    );
    assert_eq!(params.env.get("PATH"), Some(&search));
}

#[test]
fn unresumable_work_explains_why() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let registry = AgentRegistry::builtin();
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let empty_path = sandbox.bin_dir().to_string_lossy().into_owned();
    let cases = [
        (
            info("a", AgentKind::Shell, None, &cwd),
            UnavailableReason::PlainShell,
        ),
        (
            info("b", AgentKind::Claude, None, &cwd),
            UnavailableReason::NoResumeId,
        ),
        (
            info("c", AgentKind::Claude, Some("h"), &cwd),
            UnavailableReason::MissingCli("claude".into()),
        ),
        (
            info("d", AgentKind::Claude, Some("h"), "/nonexistent/wells-f55"),
            UnavailableReason::CwdMissing("/nonexistent/wells-f55".into()),
        ),
    ];
    for (source, reason) in cases {
        let closed = ClosedSession::from_info(&source);
        let plan = plan_session(&closed, &ctx(&[], &empty_path, &registry));
        let PaneRestore::Unavailable(found) = plan else {
            panic!("{} should be unavailable", source.id);
        };
        assert_eq!(found.reason, reason);
        assert!(!found.reason.message().is_empty());
    }
}

#[test]
fn offline_daemons_and_remote_machines_never_spawn() {
    let registry = AgentRegistry::builtin();
    let closed = ClosedSession::from_info(&info("s", AgentKind::Claude, Some("h"), "/"));
    let mut context = ctx(&[], "/usr/bin:/bin", &registry);
    context.online = false;
    let PaneRestore::Unavailable(local) = plan_session(&closed, &context) else {
        panic!("local offline");
    };
    assert_eq!(local.reason, UnavailableReason::DaemonOffline);
    context.machine = Some("gpu");
    let PaneRestore::Unavailable(remote) = plan_session(&closed, &context) else {
        panic!("remote offline");
    };
    assert_eq!(
        remote.reason,
        UnavailableReason::MachineOffline("gpu".into())
    );
    context.online = true;
    let PaneRestore::Unavailable(ended) = plan_session(&closed, &context) else {
        panic!("remote ended");
    };
    assert_eq!(ended.reason, UnavailableReason::RemoteEnded("gpu".into()));
}

#[test]
fn resolve_binary_rejects_relative_paths_and_missing_files() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = write_script(sandbox.bin_dir(), "codex", "exit 0").expect("fake codex");
    let fake_str = fake.to_string_lossy().into_owned();
    let path = sandbox.bin_dir().to_string_lossy().into_owned();
    assert_eq!(resolve_binary("codex", &path, None), Some(fake.clone()));
    assert_eq!(resolve_binary(&fake_str, "", None), Some(fake.clone()));
    assert_eq!(resolve_binary("codex", "", Some(&fake_str)), Some(fake));
    assert_eq!(resolve_binary("./codex", &path, None), None);
    assert_eq!(resolve_binary("claude", &path, Some(&fake_str)), None);
    assert_eq!(resolve_binary("", &path, None), None);
}

#[test]
fn fresh_command_drops_resume_flags_and_falls_back_to_a_shell() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = write_script(sandbox.bin_dir(), "claude", "exit 0").expect("fake claude");
    let path = sandbox.bin_dir().to_string_lossy().into_owned();
    let registry = AgentRegistry::builtin();
    let mut source = info("s", AgentKind::Claude, Some("h"), "/");
    source.command = vec!["claude".into(), "--resume".into(), "h".into()];
    let closed = ClosedSession::from_info(&source);
    assert_eq!(
        fresh_command(&closed, &path, &registry),
        vec![fake.to_string_lossy().into_owned()]
    );
    assert!(fresh_command(&closed, "", &registry).is_empty());
    let shell = ClosedSession::from_info(&info("z", AgentKind::Shell, None, "/"));
    assert_eq!(fresh_command(&shell, "", &registry), vec!["/bin/zsh"]);
}

#[test]
fn remap_tree_gives_fresh_pane_ids_and_keeps_ratios() {
    let root = SplitNode::Split {
        axis: SplitAxis::Vertical,
        ratio: 0.3,
        first: Box::new(SplitNode::Leaf {
            pane_id: PaneId(4),
            session_id: Some("a".into()),
        }),
        second: Box::new(SplitNode::Leaf {
            pane_id: PaneId(5),
            session_id: Some("b".into()),
        }),
    };
    let mut next = 100;
    let (tree, pairs) = remap_tree(&root, &mut || {
        next += 1;
        PaneId(next)
    });
    assert_eq!(
        pairs,
        vec![(PaneId(4), PaneId(101)), (PaneId(5), PaneId(102))]
    );
    let SplitNode::Split { ratio, first, .. } = tree else {
        panic!("split");
    };
    assert!((ratio - 0.3).abs() < f32::EPSILON);
    assert_eq!(first.session_for_pane(PaneId(101)), None);
}

#[test]
fn store_round_trips_atomically_and_moves_corrupt_files_aside() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let path = closed_tabs_path(sandbox.state_dir());
    assert!(load_closed_tabs(&path).stack.is_empty());
    let mut stack = ClosedTabStack::default();
    let mut tab = entry(0, 5);
    tab.sessions = vec![ClosedSession::from_info(&info(
        "s1",
        AgentKind::Claude,
        Some("h"),
        "/",
    ))];
    stack.push(tab);
    save_closed_tabs(&path, &stack).expect("save");
    let loaded = load_closed_tabs(&path);
    assert_eq!(loaded.warning, None);
    assert_eq!(loaded.stack, stack);

    fs::write(&path, b"{not json").expect("corrupt");
    let reset = load_closed_tabs(&path);
    assert!(reset.stack.is_empty());
    assert!(
        reset
            .warning
            .expect("warning")
            .contains("closed_tabs.json.corrupt")
    );
    assert!(path.with_file_name("closed_tabs.json.corrupt").exists());
    assert!(!path.exists());

    fs::write(&path, br#"{"version": 99, "entries": []}"#).expect("future");
    assert!(load_closed_tabs(&path).warning.is_some());
}

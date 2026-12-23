use std::collections::BTreeMap;
use std::path::Path;

use wells_core::AgentRegistry;
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionInfo, SessionMeta,
};

use super::*;
use crate::layout::{PaneId, SplitAxis, WorkspaceLayout};
use crate::preferences::AppPreferences;
use crate::state::AppState;
use crate::tool_tab::ToolKind;

fn session(id: &str, state: AgentState, running: bool) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("name-{id}")),
        labels: BTreeMap::new(),
        command: vec!["zsh".into()],
        cwd: "/tmp".into(),
        cols: 80,
        rows: 24,
        created_at_ms: 1,
        process: if running {
            ProcessState::Running { pid: 100 }
        } else {
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 2,
            }
        },
        status: AgentStatus {
            state,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn rich_state() -> AppState {
    let mut layout = WorkspaceLayout::default();
    let first = layout.focused_pane_id();
    layout.assign_session_to_pane(first, Some("s1".into()));
    let second = layout.split_focused(SplitAxis::Horizontal);
    layout.assign_session_to_pane(second, Some("s2".into()));
    layout.new_tab(Some("logs".into()));
    layout.pin_tool(ToolKind::Git);
    layout.create_space("api", None, Some("/tmp/api".into()));
    let mut state = AppState::with_registry(layout, AgentRegistry::builtin());
    state.sessions = vec![
        session("s1", AgentState::Working, true),
        session("s2", AgentState::Idle, true),
        session("s3", AgentState::Done, false),
    ];
    state.live_panes.insert(first, "s1".into());
    state.live_panes.insert(second, "s2".into());
    state.quick_reply = "half typed".into();
    state.history.query = "deploy".into();
    state
}

fn rich_parts() -> ViewParts {
    let mut ui = UiSnapshot {
        surface: SurfaceSnapshot::Dashboard("team-1".into()),
        settings: Some("Appearance".into()),
        tool_popup: Some(ToolKind::Jira),
        ..UiSnapshot::default()
    };
    ui.overlays.insert(Overlay::InspectorTimeline);
    ui.folded_teams.insert("team-2".into());
    ui.scroll.insert(1, 40);
    ViewParts {
        ui,
        launcher: Some(LauncherSnapshot {
            folder: "/tmp/api/".into(),
            name: "fixer".into(),
            agent: Some(AgentKind::Codex),
            destination: LauncherDestination::Existing("team-1".into()),
            ..LauncherSnapshot::default()
        }),
        preferences: Some(AppPreferences::default()),
        window: Some(WindowSnapshot {
            mode: WindowMode::Windowed,
            x: 10.0,
            y: 20.0,
            width: 1400.0,
            height: 900.0,
        }),
        not_restorable: Vec::new(),
    }
}

fn manifest() -> RestoreManifest {
    RestoreManifest::capture(&rich_state(), rich_parts(), 42)
}

#[test]
fn manifest_round_trips_through_json_with_every_field() {
    let mut original = manifest();
    original.layout.id_tag = 0;
    let json = serde_json::to_string(&original).expect("encode");
    let decoded: RestoreManifest = serde_json::from_str(&json).expect("decode");
    assert_eq!(decoded, original);
    assert_eq!(decoded.attached.len(), 2);
    assert_eq!(
        decoded.running.keys().collect::<Vec<_>>(),
        vec!["s1", "s2"],
        "exited sessions are not expected to run after the restart"
    );
    assert_eq!(decoded.layout.spaces.len(), 2);
    assert!(
        decoded.layout.spaces[0]
            .tabs
            .iter()
            .any(|t| t.tool == Some(ToolKind::Git))
    );
}

#[test]
fn identical_restore_reports_nothing_missing() {
    let expected = manifest();
    let mut fresh = AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
    expected.apply_to_state(&mut fresh);
    fresh.sessions = rich_state().sessions;
    fresh.live_panes = rich_state().live_panes;
    let actual = RestoreManifest::capture(&fresh, rich_parts(), 43);
    assert_eq!(missing_items(&expected, &actual), Vec::<String>::new());
}

#[test]
fn missing_lists_every_lost_item_by_name() {
    let expected = manifest();
    let mut state = rich_state();
    let first = state.layout.spaces[0].tabs[0].root.clone();
    let crate::layout::SplitNode::Split { first, .. } = first else {
        panic!("split");
    };
    let crate::layout::SplitNode::Leaf { pane_id, .. } = *first else {
        panic!("leaf");
    };
    state.sessions.retain(|s| s.id.as_str() != "s2");
    state.live_panes.clear();
    state.quick_reply.clear();
    state.layout.spaces.pop();
    let mut parts = rich_parts();
    parts.ui.scroll.clear();
    parts.ui.overlays.clear();
    parts.ui.tool_popup = None;
    parts.launcher = None;
    parts.window = None;
    let actual = RestoreManifest::capture(&state, parts, 43);
    let missing = missing_items(&expected, &actual);
    let unattached = format!("Pane {} not reattached to session name-s1", pane_id.0);
    for want in [
        "Space api",
        "Active Space",
        "Session name-s2 (no longer running)",
        unattached.as_str(),
        "Quick Reply draft",
        "Launcher and its draft",
        "Jira popup",
        "Inspector timeline",
        "Scroll position of pane 1",
        "Window position and size",
    ] {
        assert!(
            missing.iter().any(|m| m == want),
            "{want} not in {missing:?}"
        );
    }
    assert!(
        !missing
            .iter()
            .any(|m| m.contains("not reattached to session name-s2")),
        "a session that ended is reported once: {missing:?}"
    );
}

#[test]
fn layout_changes_inside_a_tab_are_named() {
    let expected = manifest();
    let mut state = rich_state();
    state.layout.select_space(0);
    let tab = &mut state.layout.spaces[0].tabs[0];
    tab.focused_pane = PaneId(999);
    tab.pinned = true;
    if let crate::layout::SplitNode::Split { ratio, .. } = &mut tab.root {
        *ratio = 0.2;
    }
    state.layout.spaces[0].tabs.swap(1, 2);
    let actual = RestoreManifest::capture(&state, rich_parts(), 43);
    let missing = missing_items(&expected, &actual);
    for want in [
        "Splits of tab 1 in Space",
        "Focused pane of tab 1 in Space",
        "Title, pin or tool of tab 1 in Space",
        "Position of tab logs in Space",
    ] {
        assert!(
            missing.iter().any(|m| m.starts_with(want)),
            "{want}: {missing:?}"
        );
    }
}

#[test]
fn items_that_cannot_be_restored_are_always_listed() {
    let mut parts = rich_parts();
    parts.not_restorable = vec!["Rename Space dialog".into()];
    let expected = RestoreManifest::capture(&rich_state(), parts.clone(), 1);
    let actual = RestoreManifest::capture(&rich_state(), parts, 2);
    assert_eq!(
        missing_items(&expected, &actual),
        vec!["Rename Space dialog"]
    );
}

#[test]
fn restart_waits_for_blocked_sessions_and_unsent_text() {
    let quiet = RestartCheck::default();
    assert_eq!(decide_restart(&quiet), RestartDecision::RestartNow);

    let mut state = rich_state();
    state.quick_reply.clear();
    state.history.query.clear();
    assert_eq!(
        decide_restart(&RestartCheck::new(&state, &Drafts::from_state(&state))),
        RestartDecision::RestartNow,
        "a History search is restored but is not unsent input"
    );

    state
        .sessions
        .push(session("s9", AgentState::Blocked, true));
    state
        .sessions
        .push(session("s8", AgentState::Blocked, false));
    state.banner_reply_draft = "yes".into();
    let mut drafts = Drafts::from_state(&state);
    drafts.preferences = Some(AppPreferences::default());
    let RestartDecision::Confirm(reasons) = decide_restart(&RestartCheck::new(&state, &drafts))
    else {
        panic!("expected a confirm");
    };
    assert_eq!(
        reasons,
        vec![
            "name-s9 is waiting for you",
            "Needs You reply has unsent changes",
            "Appearance settings has unsent changes",
        ]
    );
}

#[test]
fn launcher_and_new_session_need_real_text_to_block_a_restart() {
    let mut drafts = Drafts {
        launcher: Some(LauncherSnapshot {
            folder: "/tmp/".into(),
            ..LauncherSnapshot::default()
        }),
        new_session: Some(NewSessionSnapshot::default()),
        ..Drafts::default()
    };
    assert!(drafts.unsent().is_empty());
    drafts.new_session = Some(NewSessionSnapshot {
        command: "make".into(),
        ..NewSessionSnapshot::default()
    });
    assert_eq!(drafts.unsent(), vec!["New Session"]);
}

#[test]
fn relauncher_passes_pid_opener_and_app_as_arguments() {
    let app = Path::new("/Applications/We'lls $(x).app");
    let command = relaunch_command(Path::new(SYSTEM_OPENER), app, 4242);
    assert_eq!(command.get_program(), "/bin/sh");
    let args: Vec<_> = command.get_args().map(|a| a.to_owned()).collect();
    assert_eq!(args[0], "-c");
    assert!(args[1].to_string_lossy().contains("kill -0"));
    assert_eq!(args[2], "wells-relaunch");
    assert_eq!(args[3], "4242");
    assert_eq!(args[4], SYSTEM_OPENER);
    assert_eq!(args[5], app.as_os_str());
}

#[test]
fn relaunch_only_targets_the_bundle_this_process_runs_from() {
    let app = Path::new("/Applications/Wells.app");
    let inside = Path::new("/Applications/Wells.app/Contents/MacOS/wells-app");
    assert_eq!(relaunch_target(app, Some(inside)), Some(app.to_path_buf()));
    let cargo = Path::new("/Users/me/wells/target/debug/wells-app");
    assert_eq!(relaunch_target(app, Some(cargo)), None);
    let other = Path::new("/tmp/Other/Wells.app/Contents/MacOS/wells-app");
    assert_eq!(relaunch_target(app, Some(other)), None);
    assert_eq!(relaunch_target(app, None), None);
}

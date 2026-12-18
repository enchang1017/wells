use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollDelta, ScrollEvent, TestAppContext, VisualContext, VisualTestContext, point, px, size,
};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    SessionRecord, ShutdownHandle, TEAM_RECORD_SCHEMA_VERSION, TeamRecord, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, ProcessState,
    SessionId, SessionInfo, SessionMeta, SessionSpawnParams, TeamRole,
};
use wells_test_harness::TestSandbox;

use super::team_model::Surface;
use super::{TITLEBAR_DOUBLE_CLICK_DISPATCHES, WellsAppView, terminal_input_target};
use crate::WorkspaceLayout;
use crate::state::HistoryTab;

const LEAD_ID: &str = "s-alpha-lead";
const WORKER_ID: &str = "s-alpha-worker";
const BETA_ID: &str = "s-beta-worker";
const SOLO_ID: &str = "s-solo-shell";
const TEAM_ALPHA_ID: &str = "team-alpha";
const TEAM_BETA_ID: &str = "team-beta";

fn sandbox_paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn draw_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn query_bounds(selector: &str) -> Option<Bounds<Pixels>> {
    super::HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn require_bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    draw_frame(cx);
    let bounds = query_bounds(selector)
        .unwrap_or_else(|| panic!("expected hit_target bounds for `{selector}`"));
    assert!(
        bounds.size.width.as_f32() > 0.0 && bounds.size.height.as_f32() > 0.0,
        "bounds for `{selector}` must be non-zero, got {bounds:?}"
    );
    bounds
}

fn click_target(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    let bounds = require_bounds(cx, selector);
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw_frame(cx);
    bounds
}

fn dispatch_mouse_click(cx: &mut VisualTestContext, x: f32, y: f32, click_count: usize) {
    let position = point(px(x), px(y));
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count,
    });
    draw_frame(cx);
}

fn resize_window(cx: &mut VisualTestContext, width: f32, height: f32) {
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(width), px(height)));
    draw_frame(cx);
}

struct SessionSpec<'a> {
    id: &'a str,
    name: &'a str,
    agent: AgentKind,
    team: Option<(&'a str, &'a str, TeamRole, Option<&'a str>)>,
    state: AgentState,
    attention: Option<AttentionInfo>,
    cwd: &'a str,
    created_at_ms: u64,
}

fn make_session(spec: SessionSpec<'_>) -> SessionInfo {
    let (team_id, team_name, role, parent) = match spec.team {
        Some((tid, tname, role, parent)) => (
            Some(tid.to_owned()),
            Some(tname.to_owned()),
            role,
            parent.map(SessionId::new),
        ),
        None => (None, None, TeamRole::Solo, None),
    };
    SessionInfo {
        id: SessionId::new(spec.id),
        address: None,
        name: Some(spec.name.to_owned()),
        labels: std::collections::BTreeMap::new(),
        command: vec!["/bin/sh".to_owned()],
        cwd: spec.cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: spec.created_at_ms,
        process: ProcessState::Running { pid: 1000 },
        status: AgentStatus {
            state: spec.state,
            app: Some(spec.agent.as_str().to_owned()),
            message: spec.attention.as_ref().and_then(|a| a.reason.clone()),
            updated_at_ms: spec.created_at_ms + 500,
            attention: spec.attention,
        },
        meta: SessionMeta {
            agent_kind: Some(spec.agent),
            team_id,
            team_name,
            role,
            parent_session_id: parent,
            agent_session_hash: Some(format!("hash-{}", spec.id)),
            task_summary: Some(format!("Task for {}", spec.name)),
            worktree_path: None,
            foreground_agent: None,
        },
    }
}

fn populated_sessions() -> Vec<SessionInfo> {
    vec![
        make_session(SessionSpec {
            id: LEAD_ID,
            name: "Alpha Lead",
            agent: AgentKind::Claude,
            team: Some((TEAM_ALPHA_ID, "Alpha Team", TeamRole::Lead, None)),
            state: AgentState::Working,
            attention: None,
            cwd: "/tmp/proj-alpha",
            created_at_ms: 1_000,
        }),
        make_session(SessionSpec {
            id: WORKER_ID,
            name: "Alpha Worker",
            agent: AgentKind::Codex,
            team: Some((TEAM_ALPHA_ID, "Alpha Team", TeamRole::Worker, Some(LEAD_ID))),
            state: AgentState::Blocked,
            attention: Some(AttentionInfo {
                reason: Some("Approve database migration?".to_owned()),
                choices: vec!["Approve".to_owned(), "Reject".to_owned()],
                since_ms: 1_500,
                inferred: false,
            }),
            cwd: "/tmp/proj-alpha",
            created_at_ms: 1_200,
        }),
        make_session(SessionSpec {
            id: BETA_ID,
            name: "Beta Reviewer",
            agent: AgentKind::Gemini,
            team: Some((TEAM_BETA_ID, "Beta Team", TeamRole::Lead, None)),
            state: AgentState::Idle,
            attention: None,
            cwd: "/tmp/proj-beta",
            created_at_ms: 1_400,
        }),
        make_session(SessionSpec {
            id: SOLO_ID,
            name: "Solo Shell",
            agent: AgentKind::Shell,
            team: None,
            state: AgentState::Idle,
            attention: None,
            cwd: "/tmp/proj-solo",
            created_at_ms: 1_600,
        }),
    ]
}

fn seed_populated_view(view: &gpui::Entity<WellsAppView>, cx: &mut VisualTestContext) {
    let sessions = populated_sessions();
    let history_sessions: Vec<SessionRecord> = sessions
        .iter()
        .map(|s| SessionRecord::from_spawn(s, s.created_at_ms))
        .collect();
    let history_teams = vec![TeamRecord {
        schema_version: TEAM_RECORD_SCHEMA_VERSION,
        team_id: TEAM_ALPHA_ID.to_owned(),
        name: "Alpha Team".to_owned(),
        lead_session_id: Some(SessionId::new(LEAD_ID)),
        member_session_ids: vec![SessionId::new(LEAD_ID), SessionId::new(WORKER_ID)],
        cwd: "/tmp/proj-alpha".to_owned(),
        created_at_ms: 1_000,
        archived_at_ms: None,
        notes: Some("Primary team".to_owned()),
    }];

    view.update(cx, |view, cx| {
        view.state.daemon_connected = true;
        view.state.apply_sessions(sessions);
        view.state
            .history
            .apply_loaded(history_sessions, history_teams);
        let pane_id = view.state.layout.focused_pane_id();
        view.state
            .layout
            .assign_session_to_pane(pane_id, Some(LEAD_ID.to_owned()));
        view.state.live_panes.insert(pane_id, LEAD_ID.to_owned());
        let rt = view.pane_runtime_mut(pane_id);
        rt.grid.reset();
        rt.grid
            .feed(b"Alpha Lead ready\r\nline two output\r\nline three output\r\n");
        cx.notify();
    });
    draw_frame(cx);
}

fn open_test_view(
    cx: &mut TestAppContext,
    paths: RuntimePaths,
    layout_path: Option<PathBuf>,
) -> (gpui::Entity<WellsAppView>, &mut VisualTestContext) {
    open_test_view_with_keymap(cx, paths, layout_path, None)
}

fn open_test_view_with_keymap(
    cx: &mut TestAppContext,
    paths: RuntimePaths,
    layout_path: Option<PathBuf>,
    keymap_path: Option<PathBuf>,
) -> (gpui::Entity<WellsAppView>, &mut VisualTestContext) {
    open_test_view_with_preferences(cx, paths, layout_path, keymap_path, None)
}

fn open_test_view_with_preferences(
    cx: &mut TestAppContext,
    paths: RuntimePaths,
    layout_path: Option<PathBuf>,
    keymap_path: Option<PathBuf>,
    preferences_path: Option<PathBuf>,
) -> (gpui::Entity<WellsAppView>, &mut VisualTestContext) {
    let (view, vcx) = cx.add_window_view(|window, cx| {
        WellsAppView::new_for_ui_test_with_preferences(
            paths,
            layout_path,
            keymap_path,
            preferences_path,
            window,
            cx,
        )
    });
    resize_window(vcx, 1280.0, 820.0);
    (view, vcx)
}

#[gpui::test]
fn gui_regression_header_buttons_and_titlebar_double_click(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Verify hit_target_bounds matches GPUI's native debug_bounds identically.
    let settings_hit = require_bounds(cx, "workspace-settings");
    assert_eq!(
        Some(settings_hit),
        cx.debug_bounds("workspace-settings"),
        "hit_target_bounds must match GPUI debug_bounds pixel-for-pixel"
    );

    // 1. Search icon -> Go-To palette -> Esc closes -> Cmd+Shift+P Action palette -> Close button.
    click_target(cx, "workspace-search");
    assert!(view.read_with(cx, |v, _| v.palette.open));
    require_bounds(cx, "workspace-palette-input");
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.palette.open));

    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.palette.open));
    click_target(cx, "workspace-palette-close");
    assert!(!view.read_with(cx, |v, _| v.palette.open));

    // 2. Agents panel button -> filter clicks -> Close button.
    click_target(cx, "workspace-agents-open");
    assert!(view.read_with(cx, |v, _| v.agents_panel.open));
    require_bounds(cx, "agents-panel-dialog");
    click_target(cx, "agents-filter-needs-you");
    click_target(cx, "agents-filter-all");
    // Pressing Cmd+, while Agents panel is open must dismiss Agents and show Settings cleanly.
    cx.simulate_keystrokes("cmd-,");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.settings_open && !v.agents_panel.open));
    click_target(cx, "settings-close");
    assert!(!view.read_with(cx, |v, _| v.settings_open));

    // Re-open Agents and close via its Close button.
    click_target(cx, "workspace-agents-open");
    assert!(view.read_with(cx, |v, _| v.agents_panel.open));
    click_target(cx, "agents-panel-close");
    assert!(!view.read_with(cx, |v, _| v.agents_panel.open));

    // 3. Settings gear button -> Esc closes.
    click_target(cx, "workspace-settings");
    assert!(view.read_with(cx, |v, _| v.settings_open));
    require_bounds(cx, "settings-modal");
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.settings_open));

    // 4. Inspector header button -> opens -> Inspector close button -> closes.
    assert!(!view.read_with(cx, |v, _| v.state.layout.inspector_open));
    click_target(cx, "terminal-inspector");
    assert!(view.read_with(cx, |v, _| v.state.layout.inspector_open));
    require_bounds(cx, "inspector-panel");
    click_target(cx, "inspector-close-btn");
    assert!(!view.read_with(cx, |v, _| v.state.layout.inspector_open));

    // 5. History button -> tabs -> Close button -> Cmd+Y toggle + Esc.
    click_target(cx, "workspace-history");
    assert!(view.read_with(cx, |v, _| v.state.history.open));
    require_bounds(cx, "history-drawer-panel");
    click_target(cx, "hist-tab-Teams");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.history.tab),
        HistoryTab::Teams
    );
    click_target(cx, "hist-tab-Sessions");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.history.tab),
        HistoryTab::Sessions
    );
    click_target(cx, "history-close-btn");
    assert!(!view.read_with(cx, |v, _| v.state.history.open));

    cx.simulate_keystrokes("cmd-y");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.state.history.open));
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.state.history.open));

    // 6. Open Folder / Launcher button + Cmd+N -> Cancel & Esc.
    click_target(cx, "workspace-open-folder");
    assert!(view.read_with(cx, |v, _| v.launcher.open));
    require_bounds(cx, "folder-launcher");
    click_target(cx, "launcher-cancel");
    assert!(!view.read_with(cx, |v, _| v.launcher.open));

    cx.simulate_keystrokes("cmd-n");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.launcher.open));
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.launcher.open));

    // 7. Wells Skill button -> modal Close button.
    click_target(cx, "workspace-skill");
    assert!(view.read_with(cx, |v, _| v.skill_open));
    click_target(cx, "workspace-skill-modal-close");
    assert!(!view.read_with(cx, |v, _| v.skill_open));

    // 8. Titlebar blank double-click zooms; button double-clicks must NEVER zoom.
    let tabs_bounds = require_bounds(cx, "terminal-tabs");
    let sidebar_bar = require_bounds(cx, "workspace-titlebar");
    TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(|c| c.set(0));
    dispatch_mouse_click(
        cx,
        tabs_bounds.origin.x.as_f32() + tabs_bounds.size.width.as_f32() - 6.0,
        tabs_bounds.origin.y.as_f32() + tabs_bounds.size.height.as_f32() / 2.0,
        2,
    );
    dispatch_mouse_click(
        cx,
        sidebar_bar.origin.x.as_f32() + 45.0,
        sidebar_bar.origin.y.as_f32() + sidebar_bar.size.height.as_f32() / 2.0,
        2,
    );
    assert_eq!(
        TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(std::cell::Cell::get),
        2,
        "blank titlebar double clicks should trigger zoom handler"
    );

    TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(|c| c.set(0));
    for selector in [
        "workspace-search",
        "workspace-settings",
        "ws-tab-new-btn",
        "split-right",
        "split-down",
        "terminal-inspector",
    ] {
        // Ensure overlays are closed before measuring header button bounds.
        view.update(cx, |v, cx| {
            v.close_overlays();
            cx.notify();
        });
        let b = require_bounds(cx, selector);
        cx.simulate_event(MouseDownEvent {
            position: b.center(),
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        draw_frame(cx);
    }
    assert_eq!(
        TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(std::cell::Cell::get),
        0,
        "double-clicking interactive header buttons must never trigger titlebar zoom"
    );
}

#[gpui::test]
fn gui_regression_settings_toggles_and_persistence(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.root_dir().join("layout.json");
    WorkspaceLayout::default()
        .save_to_path(&layout_path)
        .expect("seed layout.json");

    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), Some(layout_path.clone()));
    seed_populated_view(&view, cx);

    // Open Settings via gear button click.
    click_target(cx, "workspace-settings");
    assert!(view.read_with(cx, |v, _| v.settings_open));

    // Toggle all three preferences by actual laid-out bounds.
    click_target(cx, "settings-sidebar");
    click_target(cx, "settings-inspector");
    click_target(cx, "settings-compact");

    assert!(view.read_with(cx, |v, _| {
        !v.state.layout.sidebar_visible
            && v.state.layout.inspector_open
            && v.state.layout.compact_mode
    }));

    // Verify atomic persistence on disk.
    let disk = WorkspaceLayout::load_from_path(&layout_path);
    assert!(disk.persist);
    assert!(!disk.layout.sidebar_visible);
    assert!(disk.layout.inspector_open);
    assert!(disk.layout.compact_mode);

    // Close Settings via button click.
    click_target(cx, "settings-close");
    assert!(!view.read_with(cx, |v, _| v.settings_open));

    // With sidebar hidden, header "Teams" restore button must be visible and restore sidebar.
    click_target(cx, "workspace-show-sidebar");
    assert!(view.read_with(cx, |v, _| v.state.layout.sidebar_visible));
    let disk_after_restore = WorkspaceLayout::load_from_path(&layout_path);
    assert!(disk_after_restore.layout.sidebar_visible);

    // Re-open via Cmd+, and toggle inspector & compact back off.
    cx.simulate_keystrokes("cmd-,");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.settings_open));
    click_target(cx, "settings-inspector");
    click_target(cx, "settings-compact");
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| {
        !v.settings_open && !v.state.layout.inspector_open && !v.state.layout.compact_mode
    }));
    let disk_final = WorkspaceLayout::load_from_path(&layout_path);
    assert!(!disk_final.layout.inspector_open);
    assert!(!disk_final.layout.compact_mode);
}

#[gpui::test]
fn gui_regression_splits_tabs_navigation_and_close(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Split Right (Cmd+D) and Split Down (Cmd+Shift+D).
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        2
    );
    cx.simulate_keystrokes("cmd-shift-d");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        3
    );

    // Navigate focus spatially with Cmd+Alt+Left / Right.
    let before_nav = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    cx.simulate_keystrokes("cmd-alt-left");
    draw_frame(cx);
    let after_left = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    assert_ne!(
        before_nav, after_left,
        "Cmd+Alt+Left should move pane focus"
    );
    cx.simulate_keystrokes("cmd-alt-right");
    draw_frame(cx);
    let after_right = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    assert_ne!(
        after_left, after_right,
        "Cmd+Alt+Right should move pane focus back"
    );

    // Click direct pane close button on the focused pane.
    let closing_pane = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    click_target(cx, &format!("pane-close-btn-{}", closing_pane.0));
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        2
    );

    // Click Split Right & Split Down header buttons too.
    click_target(cx, "split-right");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        3
    );
    click_target(cx, "split-down");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        4
    );

    // Close down to 1 pane with Cmd+W.
    for expected in [3, 2, 1] {
        cx.simulate_keystrokes("cmd-w");
        draw_frame(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
            expected
        );
    }

    // New Tab via Cmd+T and via "+" header button.
    cx.simulate_keystrokes("cmd-t");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 2);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        1
    );

    click_target(cx, "ws-tab-new-btn");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 3);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        2
    );

    // Assign Beta session to tab 2 so closing it exercises F60 sidebar dismissal & restore.
    view.update(cx, |v, cx| {
        let pane = v.state.layout.focused_pane_id();
        v.spawning_panes.remove(&pane);
        v.state
            .layout
            .assign_session_to_pane(pane, Some(BETA_ID.to_owned()));
        v.state.live_panes.insert(pane, BETA_ID.to_owned());
        cx.notify();
    });
    draw_frame(cx);

    // Switch tabs with Cmd+1, Cmd+2, and direct tab pill clicks.
    cx.simulate_keystrokes("cmd-1");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        0
    );
    cx.simulate_keystrokes("cmd-2");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        1
    );
    click_target(cx, "ws-tab-idx-2");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        2
    );

    // Cycle agents with Cmd+] / Cmd+[ (mapped in keymap.rs).
    let active_before_cycle = view.read_with(cx, |v, _| {
        v.state.layout.active_session_id().map(str::to_owned)
    });
    cx.simulate_keystrokes("cmd-]");
    draw_frame(cx);
    let active_after_next = view.read_with(cx, |v, _| {
        v.state.layout.active_session_id().map(str::to_owned)
    });
    assert_ne!(active_before_cycle, active_after_next);
    cx.simulate_keystrokes("cmd-[");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        active_before_cycle
    );

    // Close BETA tab via Cmd+W -> dismissed from sidebar (F60) -> restore via navigation.
    let beta_tab_idx = view.read_with(cx, |v, _| {
        v.state
            .layout
            .tabs()
            .iter()
            .position(|t| t.root.find_pane_by_session(BETA_ID).is_some())
            .expect("beta tab exists")
    });
    click_target(cx, &format!("ws-tab-idx-{beta_tab_idx}"));
    cx.simulate_keystrokes("cmd-w");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| {
        v.state.layout.is_sidebar_session_dismissed(BETA_ID)
    }));
    assert!(
        query_bounds(&format!("sidebar-session-{BETA_ID}")).is_none(),
        "dismissed session must be hidden from sidebar"
    );

    // Restore via navigation and confirm sidebar row comes back with valid bounds.
    view.update(cx, |v, cx| {
        v.focus_session_in_workspace(BETA_ID.to_owned());
        cx.notify();
    });
    require_bounds(cx, &format!("sidebar-session-{BETA_ID}"));

    // Direct click on tab close "×" button removes that tab cleanly.
    let tabs_before_close = view.read_with(cx, |v, _| v.state.layout.tabs().len());
    assert!(tabs_before_close >= 2);
    click_target(cx, &format!("ws-tab-close-{}", tabs_before_close - 1));
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.tabs().len()),
        tabs_before_close - 1
    );
}

#[gpui::test]
fn gui_regression_sidebar_team_views_and_input_isolation(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Enable mouse protocol on the active pane to detect any leaked scroll wheel events.
    let initial_pane = view.update(cx, |v, cx| {
        let pane = v.state.layout.focused_pane_id();
        v.pane_runtime_mut(pane)
            .grid
            .feed(b"\x1b[?1000h\x1b[?1006h");
        cx.notify();
        pane
    });
    draw_frame(cx);

    // 1. Click Team Dashboard -> verify surface + zero leaked terminal input.
    click_target(cx, &format!("team-Dashboard-{TEAM_ALPHA_ID}"));
    assert_eq!(
        view.read_with(cx, |v, _| v.surface.clone()),
        Surface::Dashboard(TEAM_ALPHA_ID.to_owned())
    );
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        None,
        "hidden PTY must not accept input while Team Dashboard is active"
    );
    cx.simulate_keystrokes("x y z");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.surface.clone()),
        Surface::Dashboard(TEAM_ALPHA_ID.to_owned())
    );

    // 2. Click Team Workflow -> verify surface + zero leaked terminal input -> Back to Terminal.
    click_target(cx, &format!("team-Workflow-{TEAM_ALPHA_ID}"));
    assert_eq!(
        view.read_with(cx, |v, _| v.surface.clone()),
        Surface::Workflow(TEAM_ALPHA_ID.to_owned())
    );
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        None
    );
    cx.simulate_keystrokes("a b c");
    draw_frame(cx);
    click_target(cx, "close-workspace-surface");
    assert!(view.read_with(cx, |v, _| v.surface.is_terminal()));
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        Some(initial_pane)
    );

    // 3. Click sidebar session rows (Worker, Standalone, Lead).
    click_target(cx, &format!("sidebar-session-{WORKER_ID}"));
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        Some(WORKER_ID.to_owned())
    );
    click_target(cx, &format!("sidebar-session-{SOLO_ID}"));
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        Some(SOLO_ID.to_owned())
    );
    click_target(cx, &format!("sidebar-session-{LEAD_ID}"));
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        Some(LEAD_ID.to_owned())
    );

    // 4. Agents Panel -> click blocked worker entry -> jumps cleanly and closes panel.
    click_target(cx, "workspace-agents-open");
    assert!(view.read_with(cx, |v, _| v.agents_panel.open));
    click_target(cx, &format!("agents-entry-{WORKER_ID}"));
    assert!(view.read_with(cx, |v, _| {
        !v.agents_panel.open && v.state.layout.active_session_id() == Some(WORKER_ID)
    }));

    // 5. Needs You Banner interactions: choice button, Focus button, inline reply input + Send.
    click_target(cx, "ny-choice-0");
    click_target(cx, "ny-focus-btn");
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        Some(WORKER_ID.to_owned())
    );
    click_target(cx, "ny-reply-input");
    assert!(view.read_with(cx, |v, _| v.state.banner_reply_focused));
    assert!(view.read_with(cx, |v, _| !v.terminal_edit_target_available()));
    cx.simulate_keystrokes("o k");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.banner_reply_draft.clone()),
        "ok"
    );
    click_target(cx, "ny-reply-send-btn");
    assert!(view.read_with(cx, |v, _| {
        v.state.banner_reply_draft.is_empty() && !v.state.banner_reply_focused
    }));

    // 6. Bottom Quick Reply bar: focus isolates keys, Esc restores terminal focus.
    click_target(cx, "quick-reply-input");
    assert!(view.read_with(cx, |v, _| v.state.quick_reply_focused));
    assert!(view.read_with(cx, |v, _| !v.terminal_edit_target_available()));
    cx.simulate_keystrokes("h i");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.quick_reply.clone()), "hi");
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| {
        !v.state.quick_reply_focused && v.terminal_edit_target_available()
    }));

    // 7. Overlays (History, Settings, Agents, Palette) must occlude scroll events from hidden PTY.
    view.update(cx, |v, cx| {
        v.focus_session_in_workspace(LEAD_ID.to_owned());
        let pane = v.state.layout.focused_pane_id();
        v.state.live_panes.insert(pane, LEAD_ID.to_owned());
        v.pane_runtime_mut(pane).wheel_accum_y = 0.0;
        cx.notify();
    });
    draw_frame(cx);
    let term_bounds = view.read_with(cx, |v, _| {
        v.panes
            .get(&initial_pane)
            .expect("initial pane runtime")
            .scroll_handle
            .bounds()
    });
    assert!(
        term_bounds.size.width.as_f32() > 0.0 && term_bounds.size.height.as_f32() > 0.0,
        "terminal viewport bounds must be non-zero"
    );

    for open_shortcut in ["cmd-y", "cmd-,", "cmd-shift-a", "cmd-p"] {
        cx.simulate_keystrokes(open_shortcut);
        draw_frame(cx);
        cx.simulate_event(ScrollEvent {
            position: term_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-24.0))),
            ..Default::default()
        });
        draw_frame(cx);
        assert!(
            view.read_with(cx, |v, _| {
                v.panes.values().all(|pane| pane.wheel_accum_y == 0.0)
            }),
            "overlay `{open_shortcut}` leaked wheel event to hidden terminal"
        );
        cx.simulate_keystrokes("escape");
        draw_frame(cx);
    }
}

#[gpui::test]
fn gui_regression_terminal_selection_scroll_and_responsive_stress(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Fill focused pane with 80 deterministic lines to test scrollback, drag selection, Cmd+C, Cmd+A.
    let pane_id = view.update(cx, |v, cx| {
        let pane = v.state.layout.focused_pane_id();
        let rt = v.pane_runtime_mut(pane);
        rt.grid.reset();
        let mut payload = String::new();
        for idx in 1..=80 {
            payload.push_str(&format!("LINE-{idx:02} WELLS_SELECTION_TOKEN\r\n"));
        }
        rt.grid.feed(payload.as_bytes());
        rt.scroll_handle.scroll_to_bottom();
        rt.follow_tail = true;
        cx.notify();
        pane
    });
    draw_frame(cx);

    // 1. Mouse wheel scroll up on terminal scroll area (use tracked viewport bounds from ScrollHandle).
    let scroll_bounds = view.read_with(cx, |v, _| {
        v.panes
            .get(&pane_id)
            .expect("focused pane runtime")
            .scroll_handle
            .bounds()
    });
    assert!(
        scroll_bounds.size.width.as_f32() > 0.0 && scroll_bounds.size.height.as_f32() > 0.0,
        "terminal scroll viewport bounds must be non-zero, got {scroll_bounds:?}"
    );
    cx.simulate_event(ScrollEvent {
        position: scroll_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(200.0))),
        ..Default::default()
    });
    draw_frame(cx);

    // Scrolling up disables follow_tail and reveals the "↓ Bottom" button in the pane header.
    assert!(
        !view.read_with(cx, |v, _| v
            .panes
            .get(&pane_id)
            .is_none_or(|rt| rt.follow_tail)),
        "scrolling up should pause follow_tail"
    );
    require_bounds(cx, &format!("pane-bottom-btn-{}", pane_id.0));

    // Re-read viewport bounds after pane header appeared, then mouse-drag select + Cmd+C copy.
    let scroll_bounds = view.read_with(cx, |v, _| {
        v.panes
            .get(&pane_id)
            .expect("focused pane runtime")
            .scroll_handle
            .bounds()
    });
    let drag_start = point(
        scroll_bounds.origin.x + px(14.0),
        scroll_bounds.origin.y + px(18.0),
    );
    let drag_end = point(
        scroll_bounds.origin.x + px(260.0),
        scroll_bounds.origin.y + px(54.0),
    );
    cx.simulate_event(MouseDownEvent {
        position: drag_start,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseMoveEvent {
        position: drag_end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    cx.simulate_event(MouseUpEvent {
        position: drag_end,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    draw_frame(cx);

    assert!(
        view.read_with(cx, |v, _| v.has_non_empty_selection(pane_id)),
        "mouse drag across terminal lines must create a non-empty selection"
    );
    // Selection chip appears in pane header with valid bounds; clicking "↓ Bottom" resumes tailing.
    require_bounds(cx, &format!("pane-copy-btn-{}", pane_id.0));
    click_target(cx, &format!("pane-bottom-btn-{}", pane_id.0));
    assert!(
        view.read_with(cx, |v, _| v
            .panes
            .get(&pane_id)
            .is_some_and(|rt| rt.follow_tail)),
        "clicking ↓ Bottom should resume follow_tail"
    );

    cx.simulate_keystrokes("cmd-c");
    draw_frame(cx);
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        copied.contains("LINE-") || copied.contains("WELLS_SELECTION_TOKEN"),
        "Cmd+C should copy dragged terminal text, got {copied:?}"
    );

    // 3. Cmd+A selects all rendered lines and Cmd+C copies line 1 and line 80.
    cx.simulate_keystrokes("cmd-a");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.has_non_empty_selection(pane_id)));
    cx.simulate_keystrokes("cmd-c");
    draw_frame(cx);
    let all_copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        all_copied.contains("LINE-01")
            && all_copied.contains("LINE-75")
            && all_copied.lines().count() >= 70,
        "Cmd+A + Cmd+C must include full rendered buffer, got len={}, lines={}",
        all_copied.len(),
        all_copied.lines().count()
    );

    // 4. Responsive stress across wide (1440x900), standard (1280x820), narrow (720x520).
    for (width, height) in [(1440.0, 900.0), (1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, width, height);

        // Quick-reply input must never overlap the Send button at any viewport width.
        let qr_input = require_bounds(cx, "quick-reply-input");
        let qr_send = require_bounds(cx, "quick-reply-send-btn");
        assert!(
            qr_input.right() <= qr_send.left(),
            "quick-reply-input ({qr_input:?}) overlapped quick-reply-send-btn ({qr_send:?}) at {width}x{height}"
        );

        // Open & close Settings by clicking gear and close button.
        click_target(cx, "workspace-settings");
        require_bounds(cx, "settings-modal");
        click_target(cx, "settings-close");

        // Open & close Palette by clicking search icon and Escape.
        click_target(cx, "workspace-search");
        require_bounds(cx, "workspace-palette-input");
        cx.simulate_keystrokes("escape");
        draw_frame(cx);

        // Open & close Inspector.
        click_target(cx, "terminal-inspector");
        require_bounds(cx, "inspector-panel");
        click_target(cx, "inspector-close-btn");

        // Open & close History.
        click_target(cx, "workspace-history");
        require_bounds(cx, "history-drawer-panel");
        click_target(cx, "history-close-btn");

        // Switch to Team Dashboard and Team Workflow, then back to Terminal.
        click_target(cx, &format!("team-Dashboard-{TEAM_ALPHA_ID}"));
        click_target(cx, &format!("team-Workflow-{TEAM_ALPHA_ID}"));
        click_target(cx, "close-workspace-surface");
        assert!(view.read_with(cx, |v, _| v.surface.is_terminal()));
    }
}

struct IsolatedDaemonHandle {
    paths: RuntimePaths,
    shutdown_handle: ShutdownHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl IsolatedDaemonHandle {
    fn start(paths: RuntimePaths) -> Self {
        let ready_paths = paths.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<ShutdownHandle, String>>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime for isolated daemon");
            rt.block_on(async move {
                let notifier: Arc<dyn Notifier> = Arc::new(MockNotifier::new());
                let server = match DaemonServer::bind_with_notifier(
                    ready_paths,
                    NotificationConfig {
                        enabled: false,
                        ..NotificationConfig::default()
                    },
                    notifier,
                )
                .await
                {
                    Ok(server) => server,
                    Err(err) => {
                        let _ = tx.send(Err(err.to_string()));
                        return;
                    }
                };
                let shutdown_handle = server.shutdown_handle();
                let _ = tx.send(Ok(shutdown_handle));
                let _ = server.run().await;
            });
        });
        let shutdown_handle = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("daemon start signal")
            .expect("daemon bind succeeded");
        Self {
            paths,
            shutdown_handle,
            thread: Some(thread),
        }
    }

    fn shutdown(&mut self) {
        let sock = self.paths.socket_path.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("shutdown runtime");
        rt.block_on(async move {
            if let Ok(mut client) = DaemonClient::connect(&sock).await {
                let _ = client.shutdown(true).await;
            }
        });
        self.shutdown_handle.trigger();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IsolatedDaemonHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.shutdown();
        }
    }
}

fn poll_view_until(
    view: &gpui::Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&WellsAppView) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let matched = view.update(cx, |view, cx| {
            if view.drain_backend_events() {
                cx.notify();
            }
            predicate(view)
        });
        draw_frame(cx);
        if matched {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for GUI state condition: {label}"
        );
        std::thread::park_timeout(Duration::from_millis(15));
    }
}

#[gpui::test]
fn gui_regression_live_daemon_click_and_shortcut_roundtrip(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let paths = sandbox_paths(&sandbox);
    let mut daemon = IsolatedDaemonHandle::start(paths.clone());

    // Seed a real live echoing session inside the isolated daemon.
    let seed_session_id = {
        let sock = paths.socket_path.clone();
        let cwd = sandbox.root_dir().to_string_lossy().into_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("seed runtime");
        rt.block_on(async move {
            let mut client = DaemonClient::connect(&sock)
                .await
                .expect("connect to isolated daemon");
            let spawned = client
                .session_spawn(&SessionSpawnParams {
                    name: Some("live-echo".to_owned()),
                    command: vec![
                        "/bin/sh".to_owned(),
                        "-c".to_owned(),
                        "printf 'WELLS_LIVE_READY\\n'; while IFS= read -r line; do printf 'ECHO:%s\\n' \"$line\"; done"
                            .to_owned(),
                    ],
                    cwd: Some(cwd),
                    cols: Some(80),
                    rows: Some(24),
                    env: std::collections::BTreeMap::new(),
                    agent_kind: Some(AgentKind::Shell),
                    team_id: Some("live-team".to_owned()),
                    team_name: Some("Live Team".to_owned()),
                    role: Some(TeamRole::Lead),
                    parent_session_id: None,
                    agent_session_hash: None,
                    worktree_path: None,
                    task_summary: Some("Live roundtrip echo".to_owned()),
                    labels: std::collections::BTreeMap::new(),
                })
                .await
                .expect("spawn live echo session");
            spawned.session.id.as_str().to_owned()
        })
    };

    let (view, cx) = open_test_view(cx, paths.clone(), None);

    // Wait for daemon connection, session sync, attach, and live output rendering.
    poll_view_until(
        &view,
        cx,
        Duration::from_secs(6),
        "live session connected and WELLS_LIVE_READY rendered",
        |v| {
            v.state.daemon_connected
                && v.state.session_by_id(&seed_session_id).is_some()
                && v.panes.values().any(|rt| {
                    rt.grid
                        .rendered_lines()
                        .iter()
                        .any(|line| crate::line_plain_text(line).contains("WELLS_LIVE_READY"))
                })
        },
    );

    // Exercise Quick Reply click + typing + Send against the REAL live PTY session.
    click_target(cx, "quick-reply-input");
    cx.simulate_keystrokes("p i n g - f 6 2");
    draw_frame(cx);
    click_target(cx, "quick-reply-send-btn");

    poll_view_until(
        &view,
        cx,
        Duration::from_secs(5),
        "ECHO:ping-f62 rendered in live PTY grid",
        |v| {
            v.panes.values().any(|rt| {
                rt.grid
                    .rendered_lines()
                    .iter()
                    .any(|line| crate::line_plain_text(line).contains("ECHO:ping-f62"))
            })
        },
    );

    // Open Inspector via header button and verify live inspector view model.
    click_target(cx, "terminal-inspector");
    assert!(view.read_with(cx, |v, _| {
        v.state.layout.inspector_open
            && v.state
                .inspector_view_model()
                .is_some_and(|vm| vm.session_id == seed_session_id)
    }));
    click_target(cx, "inspector-close-btn");

    // Split Right (Cmd+D) -> spawns a real second session on the live daemon.
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    poll_view_until(
        &view,
        cx,
        Duration::from_secs(6),
        "Cmd+D split spawned second live session",
        |v| v.state.layout.active_tab().pane_count() == 2 && v.state.sessions.len() >= 2,
    );

    // Close the newly split pane with Cmd+W.
    cx.simulate_keystrokes("cmd-w");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().pane_count()),
        1
    );

    // New Tab (Cmd+T) -> switch back with Cmd+1 -> close second tab via close button.
    cx.simulate_keystrokes("cmd-t");
    draw_frame(cx);
    poll_view_until(
        &view,
        cx,
        Duration::from_secs(6),
        "Cmd+T spawned tab session",
        |v| v.state.layout.tabs().len() == 2 && v.state.sessions.len() >= 3,
    );
    cx.simulate_keystrokes("cmd-1");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab_index()),
        0
    );
    click_target(cx, "ws-tab-close-1");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 1);

    // Cleanly shut down isolated daemon (kills all managed PTYs) and verify zero leaks.
    daemon.shutdown();
    sandbox.assert_no_leaks().expect("zero sandbox leaks");
}

#[gpui::test]
fn gui_regression_spaces_crud_reorder_isolation_and_goto(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.root_dir().join("layout.json");
    WorkspaceLayout::default()
        .save_to_path(&layout_path)
        .expect("seed layout.json");

    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), Some(layout_path.clone()));
    seed_populated_view(&view, cx);

    // Set Space 1's default_cwd to `/tmp/proj-alpha` so we verify two Spaces sharing the same folder.
    let space1_pane = view.update(cx, |v, cx| {
        v.state.layout.spaces[0].default_cwd = Some("/tmp/proj-alpha".to_owned());
        let p = v.state.layout.focused_pane_id();
        cx.notify();
        p
    });
    draw_frame(cx);

    // Deleting the last remaining Space must be rejected cleanly.
    click_target(cx, "space-delete-btn");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.spaces.len()), 1);

    // 1. Click "+ Space" -> opens modal -> rejects empty name -> creates Space 2 on same folder.
    click_target(cx, "space-new-btn");
    assert!(view.read_with(cx, |v, _| v.space_modal.open));
    require_bounds(cx, "space-modal");
    require_bounds(cx, "space-form-name");
    require_bounds(cx, "space-form-cwd");
    require_bounds(cx, "space-form-machine");

    // Empty name is rejected and modal stays open; shortcuts must NOT leak to hidden PTY!
    click_target(cx, "space-form-submit");
    assert!(view.read_with(cx, |v, _| v.space_modal.open
        && v.space_modal.error.is_some()));
    assert!(view.read_with(cx, |v, _| !v.terminal_edit_target_available()));

    // Type Space name and submit (default_cwd inherited `/tmp/proj-alpha`).
    cx.simulate_input("Debug Space");
    draw_frame(cx);
    click_target(cx, "space-form-submit");

    assert!(view.read_with(cx, |v, _| !v.space_modal.open));
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.spaces.len()), 2);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[1].name.clone()),
        "Debug Space"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[1].default_cwd.clone()),
        Some("/tmp/proj-alpha".to_owned())
    );
    assert_ne!(
        view.read_with(cx, |v, _| v.state.layout.spaces[0].id.clone()),
        view.read_with(cx, |v, _| v.state.layout.spaces[1].id.clone()),
        "two Spaces on the same folder must have distinct SpaceIds"
    );

    // Hidden Space 1's PTY must receive ZERO input while Space 2 is active!
    let space2_pane = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());
    assert_ne!(space2_pane, space1_pane);
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        None,
        "empty new Space must not leak input to Space 1's hidden PTY"
    );
    cx.simulate_keystrokes("x y z");
    draw_frame(cx);

    // Attach SOLO_ID to Space 2 -> input targets ONLY Space 2's pane, never Space 1's hidden pane.
    view.update(cx, |v, cx| {
        v.spawning_panes.remove(&space2_pane);
        v.state
            .layout
            .assign_session_to_pane(space2_pane, Some(SOLO_ID.to_owned()));
        v.state.live_panes.insert(space2_pane, SOLO_ID.to_owned());
        cx.notify();
    });
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        Some(space2_pane)
    );

    // Teams and Standalone sidebar rows remain completely intact across Space switches.
    require_bounds(cx, &format!("sidebar-session-{LEAD_ID}"));
    require_bounds(cx, &format!("sidebar-session-{SOLO_ID}"));

    // 2. Rename Space 2 via click on Rename button -> reject empty -> save new name.
    click_target(cx, "space-rename-btn");
    assert!(view.read_with(cx, |v, _| v.space_modal.open));
    cx.simulate_keystrokes("backspace");
    draw_frame(cx);
    click_target(cx, "space-form-submit");
    assert!(view.read_with(cx, |v, _| v.space_modal.open
        && v.space_modal.error.is_some()));

    cx.simulate_input("Debug Renamed");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.space_modal.open));
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_space().name.clone()),
        "Debug Renamed"
    );

    // 3. Reorder Space 2 up -> moves to index 0 while staying active -> move back down to index 1.
    click_target(cx, "space-move-up-btn");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 0);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[0].name.clone()),
        "Debug Renamed"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[1].name.clone()),
        "Default"
    );

    click_target(cx, "space-move-down-btn");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[0].name.clone()),
        "Default"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[1].name.clone()),
        "Debug Renamed"
    );

    // 4. Switch to Space 0 by clicking space-item-0 -> swaps tabs/panes cleanly back to LEAD_ID.
    click_target(cx, "space-item-0");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 0);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.focused_pane_id()),
        space1_pane
    );
    assert_eq!(
        view.read_with(cx, |v, _| terminal_input_target(&v.state, &v.surface)),
        Some(space1_pane)
    );

    // 5. Quick Go-To (Cmd+P) searches Spaces by name and jumps straight to "Debug Renamed".
    cx.simulate_keystrokes("cmd-p");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.palette.open));
    cx.simulate_input("Debug Renamed");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.palette.open));
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 1);
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.state.layout.active_session_id().map(str::to_owned)
        }),
        Some(SOLO_ID.to_owned())
    );

    // Verify persisted v4 layout on disk before deleting Space 2.
    let disk_two = WorkspaceLayout::load_from_path(&layout_path);
    assert!(disk_two.persist);
    assert_eq!(disk_two.layout.spaces.len(), 2);
    assert_eq!(disk_two.layout.spaces[1].name, "Debug Renamed");

    // 6. Delete Space 2 -> detaches its pane without killing SOLO_ID daemon session!
    click_target(cx, "space-delete-btn");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.spaces.len()), 1);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 0);
    assert!(view.read_with(cx, |v, _| !v.state.live_panes.contains_key(&space2_pane)));
    assert!(
        view.read_with(cx, |v, _| v.state.session_by_id(SOLO_ID).is_some()),
        "deleting a Space must never kill underlying daemon sessions"
    );
    require_bounds(cx, &format!("sidebar-session-{SOLO_ID}"));

    let disk_after_delete = WorkspaceLayout::load_from_path(&layout_path);
    assert!(disk_after_delete.persist);
    assert_eq!(disk_after_delete.layout.spaces.len(), 1);
}

#[gpui::test]
fn gui_regression_tabs_rename_pin_park_move_and_pane_zoom_swap_equalize(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.root_dir().join("layout.json");
    WorkspaceLayout::default()
        .save_to_path(&layout_path)
        .expect("seed layout.json");

    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), Some(layout_path.clone()));
    seed_populated_view(&view, cx);

    let pane1 = view.read_with(cx, |v, _| v.state.layout.focused_pane_id());

    // 1. Split into 2 panes -> assign BETA_ID to pane2 -> skew ratio to 0.35 -> Zoom via Cmd+Shift+Enter!
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    let pane2 = view.update(cx, |v, cx| {
        let p2 = v.state.layout.focused_pane_id();
        v.spawning_panes.remove(&p2);
        v.state
            .layout
            .assign_session_to_pane(p2, Some(BETA_ID.to_owned()));
        v.state.live_panes.insert(p2, BETA_ID.to_owned());
        v.state.layout.set_split_ratio(&[], 0.35);
        cx.notify();
        p2
    });
    draw_frame(cx);
    require_bounds(cx, &format!("term-scroll-{}", pane1.0));
    require_bounds(cx, &format!("term-scroll-{}", pane2.0));
    require_bounds(cx, &format!("pane-kill-btn-{}", pane2.0));
    require_bounds(cx, &format!("pane-close-btn-{}", pane2.0));

    cx.simulate_keystrokes("cmd-shift-enter");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.zoomed_pane_id()),
        Some(pane2),
        "Cmd+Shift+Enter should zoom the focused split pane"
    );
    // Only the zoomed pane renders; sibling pane is hidden while tree & ratio remain intact.
    require_bounds(cx, &format!("term-scroll-{}", pane2.0));
    assert!(
        query_bounds(&format!("term-scroll-{}", pane1.0)).is_none(),
        "sibling pane must not render while focused pane is zoomed"
    );
    // Clicking the ZOOMED badge pill restores the split tree with its exact 0.35 ratio preserved!
    click_target(cx, "pane-zoom-badge");
    assert!(!view.read_with(cx, |v, _| v.state.layout.is_active_tab_zoomed()));
    require_bounds(cx, &format!("term-scroll-{}", pane1.0));
    require_bounds(cx, &format!("term-scroll-{}", pane2.0));
    view.read_with(cx, |v, _| match &v.state.layout.active_tab().root {
        crate::SplitNode::Split { ratio, .. } => {
            assert!(
                (*ratio - 0.35).abs() < 1e-6,
                "ratio should stay 0.35 after unzoom"
            )
        }
        other => panic!("expected split node after unzoom, got {other:?}"),
    });

    // 2. Swap pane2 left (Ctrl+Alt+Left) -> verify pane order swapped and focus follows pane2.
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.pane_ids()),
        vec![pane1, pane2]
    );
    cx.simulate_keystrokes("ctrl-alt-left");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.pane_ids()),
        vec![pane2, pane1]
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.focused_pane_id()),
        pane2
    );

    // 3. Keyboard resize (Cmd+Alt+]) and Equalize Splits via Command Palette.
    cx.simulate_keystrokes("cmd-alt-]");
    draw_frame(cx);
    view.read_with(cx, |v, _| match &v.state.layout.active_tab().root {
        crate::SplitNode::Split { ratio, .. } => {
            assert!(
                (*ratio - 0.40).abs() < 1e-4,
                "expected ratio ~0.40, got {ratio}"
            )
        }
        other => panic!("expected split node, got {other:?}"),
    });

    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Equalize Splits");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    view.read_with(cx, |v, _| match &v.state.layout.active_tab().root {
        crate::SplitNode::Split { ratio, .. } => {
            assert!(
                (*ratio - crate::DEFAULT_SPLIT_RATIO).abs() < 1e-6,
                "Equalize Splits must reset ratio to 0.5, got {ratio}"
            )
        }
        other => panic!("expected split node, got {other:?}"),
    });

    // 4. Rename Tab via double-click on tab label -> verify strict input isolation -> save title.
    let tab0_bounds = require_bounds(cx, "ws-tab-idx-0");
    dispatch_mouse_click(
        cx,
        tab0_bounds.center().x.as_f32(),
        tab0_bounds.center().y.as_f32(),
        2,
    );
    assert!(
        view.read_with(cx, |v, _| v.tab_rename_modal.open),
        "double-clicking a tab pill must open the rename modal"
    );
    require_bounds(cx, "tab-rename-modal");
    assert!(
        view.read_with(cx, |v, _| !v.terminal_edit_target_available()),
        "hidden PTY must receive zero keystrokes while tab rename modal is open"
    );
    cx.simulate_input("Deploy Ops");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.tab_rename_modal.open));
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().title.clone()),
        Some("Deploy Ops".to_owned())
    );

    // 5. Open a second tab, assign SOLO_ID, Pin it via Command Palette, verify close protection!
    cx.simulate_keystrokes("cmd-t");
    draw_frame(cx);
    let tab2_id = view.update(cx, |v, cx| {
        let p = v.state.layout.focused_pane_id();
        v.spawning_panes.remove(&p);
        v.state
            .layout
            .assign_session_to_pane(p, Some(SOLO_ID.to_owned()));
        v.state.live_panes.insert(p, SOLO_ID.to_owned());
        let tid = v.state.layout.active_tab().id;
        v.state.layout.rename_tab(tid, Some("Solo Tab".into()));
        cx.notify();
        tid
    });
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 2);

    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Toggle Pin Tab");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| {
        v.state.layout.tabs()[0].id == tab2_id
            && v.state.layout.tabs()[0].pinned
            && v.state.layout.active_tab_index() == 0
    }));
    // Pinned tab hides its close `×` button and rejects accidental Cmd+W / Cmd+Shift+W!
    assert!(query_bounds("ws-tab-close-0").is_none());
    cx.simulate_keystrokes("cmd-w");
    draw_frame(cx);
    cx.simulate_keystrokes("cmd-shift-w");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.tabs().len()),
        2,
        "pinned tab must be protected from accidental close"
    );

    // Unpin tab 2 before parking it.
    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Toggle Pin Tab");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.state.layout.active_tab().pinned));

    // 6. Park active tab via Command Palette -> Parked pill appears -> click pill & Enter restores it!
    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Park Tab");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.parked_tabs.len()),
        1
    );
    // Parked tab's daemon session remains alive & visible in sidebar.
    assert!(view.read_with(cx, |v, _| {
        !v.state.layout.is_sidebar_session_dismissed(SOLO_ID)
    }));

    click_target(cx, "ws-parked-tabs-btn");
    assert!(view.read_with(cx, |v, _| v.palette.open));
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.palette.open));
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.tabs().len()), 2);
    assert!(view.read_with(cx, |v, _| v.state.layout.parked_tabs.is_empty()));
    assert_eq!(
        view.read_with(cx, |v, _| v
            .state
            .layout
            .active_session_id()
            .map(str::to_owned)),
        Some(SOLO_ID.to_owned())
    );

    // 7. Create a second Space and move the active tab to it via Command Palette!
    click_target(cx, "space-new-btn");
    cx.simulate_input("Ops Space");
    draw_frame(cx);
    click_target(cx, "space-form-submit");
    assert_eq!(view.read_with(cx, |v, _| v.state.layout.spaces.len()), 2);

    // Switch back to Space 0, select Solo Tab, and move it into Ops Space.
    click_target(cx, "space-item-0");
    let solo_idx = view.read_with(cx, |v, _| {
        v.state
            .layout
            .tabs()
            .iter()
            .position(|t| t.id == tab2_id)
            .expect("solo tab in space 0")
    });
    click_target(cx, &format!("ws-tab-idx-{solo_idx}"));

    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Move Tab to Space");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);

    assert_eq!(view.read_with(cx, |v, _| v.state.layout.active_space), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_space().name.clone()),
        "Ops Space"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.active_tab().id),
        tab2_id
    );
    assert_eq!(
        view.read_with(cx, |v, _| v
            .state
            .layout
            .active_session_id()
            .map(str::to_owned)),
        Some(SOLO_ID.to_owned())
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.spaces[0].tabs.len()),
        1
    );

    // Verify full persisted layout round-trip on disk.
    let disk = WorkspaceLayout::load_from_path(&layout_path);
    assert!(disk.persist);
    assert_eq!(disk.layout.spaces.len(), 2);
    assert_eq!(
        disk.layout.spaces[0].tabs[0].title.as_deref(),
        Some("Deploy Ops")
    );
    assert!(disk.layout.spaces[1].tabs.iter().any(|t| t.id == tab2_id));
}

#[gpui::test]
fn gui_regression_f31_terminal_search_ime_links_clear_and_font_zoom(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.state_dir().join("layout-f31.json");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), Some(layout_path.clone()));
    seed_populated_view(&view, cx);

    // Seed rich multi-line scrollback + viewport with ASCII, CJK table, Emoji, and URLs.
    view.update(cx, |v, cx| {
        let pane_id = v.state.layout.focused_pane_id();
        let rt = v.pane_runtime_mut(pane_id);
        rt.grid.resize(80, 6);
        rt.grid.reset();
        for i in 1..=12 {
            rt.grid
                .feed(format!("scrollback-{i:02} Alpha entry\r\n").as_bytes());
        }
        rt.grid.feed("│ 階段 │ 項目 │ 狀態 │\r\n".as_bytes());
        rt.grid.feed("│ Step │ Item │ Done │ 🚀\r\n".as_bytes());
        rt.grid
            .feed(b"Docs: https://example.com/wells and crates/wells-app/src/ui.rs:42\r\n");
        rt.grid.feed(b"final alpha line");
        cx.notify();
    });
    draw_frame(cx);

    // 1. Bare Cmd+F MUST remain unbound (F25 / Herdr profile rule).
    cx.simulate_keystrokes("cmd-f");
    draw_frame(cx);
    assert!(
        view.read_with(cx, |v, _| !v.term_search.open),
        "bare Cmd+F must not open terminal search"
    );

    // 2. Open Terminal Search via Cmd+Shift+F and verify all hit targets render.
    cx.simulate_keystrokes("cmd-shift-f");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.term_search.open));
    for selector in [
        "term-search-bar",
        "term-search-input",
        "term-search-prev",
        "term-search-next",
        "term-search-case",
        "term-search-close",
    ] {
        require_bounds(cx, selector);
    }

    // Type query -> live matches across scrollback + viewport, navigate Next / Prev / Case toggle.
    cx.simulate_input("alpha");
    draw_frame(cx);
    let total_ci = view.read_with(cx, |v, _| v.term_search.matches.len());
    assert_eq!(total_ci, 13, "expected 12 Alpha + 1 alpha matches");
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.counter_label()),
        format!("1 / {total_ci}")
    );

    // Enter jumps to next match; Shift+Enter jumps back; Prev/Next buttons work too.
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.term_search.current), 1);

    cx.simulate_keystrokes("shift-enter");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.term_search.current), 0);

    click_target(cx, "term-search-next");
    assert_eq!(view.read_with(cx, |v, _| v.term_search.current), 1);
    click_target(cx, "term-search-prev");
    assert_eq!(view.read_with(cx, |v, _| v.term_search.current), 0);

    // Toggle case sensitivity -> only lowercase "alpha" (1 match).
    click_target(cx, "term-search-case");
    assert!(view.read_with(cx, |v, _| v.term_search.case_sensitive));
    assert_eq!(view.read_with(cx, |v, _| v.term_search.matches.len()), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.counter_label()),
        "1 / 1"
    );

    // 3. IME composition via EntityInputHandler marks preedit cleanly & commits UTF-8 to search input.
    use gpui::EntityInputHandler as _;
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "ㄐㄧㄝ", Some(0..3), window, cx);
        });
    });
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.ime.is_composing()));
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.query.clone()),
        "alpha",
        "unfinished IME preedit must not alter committed search query"
    );
    // Raw keystrokes while IME is composing are guarded and do not duplicate.
    cx.simulate_keystrokes("x");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.query.clone()),
        "alpha"
    );

    // Commit Chinese text via IME -> clears marked text and appends to search query.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.term_search.query.clear();
            v.term_search.case_sensitive = false;
            v.replace_text_in_range(None, "階段", window, cx);
        });
    });
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.ime.is_composing()));
    assert_eq!(
        view.read_with(cx, |v, _| v.term_search.query.clone()),
        "階段"
    );
    assert_eq!(view.read_with(cx, |v, _| v.term_search.matches.len()), 1);

    // Esc closes search bar cleanly.
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.term_search.open));
    assert!(query_bounds("term-search-bar").is_none());

    // 4. Open Terminal Search via Command Palette ("Find in Terminal").
    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    cx.simulate_input("Find in Terminal");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.term_search.open));
    click_target(cx, "term-search-close");
    assert!(view.read_with(cx, |v, _| !v.term_search.open));

    // 5. Cmd+Click over a detected URL opens it via the testable handler without starting selection.
    let (click_x, click_y) = view.read_with(cx, |v, _| {
        let pane_id = v.state.layout.focused_pane_id();
        let rt = v.panes.get(&pane_id).expect("pane runtime");
        let lines = rt.grid.rendered_lines();
        let url_line_idx = lines
            .iter()
            .position(|l| crate::terminal::line_plain_text(l).contains("https://example.com/wells"))
            .expect("url line");
        let bounds = rt.scroll_handle.bounds();
        let offset_y = rt.scroll_handle.offset().y.as_f32();
        let x = bounds.origin.x.as_f32()
            + crate::terminal::TERMINAL_PADDING_PX
            + 12.0 * v.terminal_char_width;
        let y = bounds.origin.y.as_f32()
            + crate::terminal::TERMINAL_PADDING_PX
            + (url_line_idx as f32 + 0.5) * v.terminal_line_height
            + offset_y;
        (x, y)
    });
    let cmd_pos = point(px(click_x), px(click_y));
    cx.simulate_event(MouseDownEvent {
        position: cmd_pos,
        button: MouseButton::Left,
        modifiers: Modifiers {
            platform: true,
            ..Modifiers::none()
        },
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: cmd_pos,
        button: MouseButton::Left,
        modifiers: Modifiers {
            platform: true,
            ..Modifiers::none()
        },
        click_count: 1,
    });
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.opened_links.borrow().clone()),
        vec!["https://example.com/wells".to_owned()]
    );

    // 6. Font zoom (`⌘=`, `⌘-`, `⌘0`) updates metrics, persists to `layout.json`, and renders cleanly.
    assert_eq!(
        view.read_with(cx, |v, _| v.terminal_font_size),
        crate::terminal::TERMINAL_FONT_PX
    );
    cx.simulate_keystrokes("cmd-=");
    draw_frame(cx);
    cx.simulate_keystrokes("cmd-=");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.terminal_font_size), 15.0);
    let persisted = WorkspaceLayout::load_from_path(&layout_path);
    assert!(persisted.persist);
    assert_eq!(persisted.layout.terminal_font_size, Some(15.0));

    cx.simulate_keystrokes("cmd--");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.terminal_font_size), 14.0);

    cx.simulate_keystrokes("cmd-0");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.terminal_font_size),
        crate::terminal::TERMINAL_FONT_PX
    );
    let persisted_reset = WorkspaceLayout::load_from_path(&layout_path);
    assert_eq!(persisted_reset.layout.terminal_font_size, None);

    // 7. Cmd+K clears scrollback and visible screen cleanly.
    cx.simulate_keystrokes("cmd-k");
    draw_frame(cx);
    let remaining_text = view.read_with(cx, |v, _| {
        let pane_id = v.state.layout.focused_pane_id();
        v.panes
            .get(&pane_id)
            .map(|rt| rt.grid.plain_text())
            .unwrap_or_default()
    });
    assert!(
        remaining_text.trim().is_empty(),
        "Cmd+K must clear terminal screen and scrollback, got: {remaining_text:?}"
    );
}

#[gpui::test]
fn gui_regression_f31_search_isolates_live_pty_and_ime_commits_to_pty(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let paths = sandbox_paths(&sandbox);
    let mut daemon = IsolatedDaemonHandle::start(paths.clone());

    let live_session_id = {
        let sock = paths.socket_path.clone();
        let cwd = sandbox.root_dir().to_string_lossy().into_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("seed runtime");
        rt.block_on(async move {
            let mut rpc = DaemonClient::connect(&sock)
                .await
                .expect("connect to isolated daemon");
            let spawned = rpc
                .session_spawn(&SessionSpawnParams {
                    command: vec![
                        "/bin/sh".to_owned(),
                        "-c".to_owned(),
                        "stty -echo; echo READY_F31; while IFS= read -r line; do printf 'PTY:%s\\n' \"$line\"; done".to_owned(),
                    ],
                    name: Some("F31 Live Shell".to_owned()),
                    cwd: Some(cwd),
                    cols: Some(DEFAULT_COLS),
                    rows: Some(DEFAULT_ROWS),
                    env: std::collections::BTreeMap::new(),
                    agent_kind: Some(AgentKind::Shell),
                    team_id: None,
                    team_name: None,
                    role: None,
                    parent_session_id: None,
                    agent_session_hash: None,
                    worktree_path: None,
                    task_summary: None,
                    labels: std::collections::BTreeMap::new(),
                })
                .await
                .expect("spawn live echo shell");
            spawned.session.id.as_str().to_owned()
        })
    };

    let layout_path = sandbox.state_dir().join("layout-f31-live.json");
    let (view, vcx) = open_test_view(cx, paths.clone(), Some(layout_path));

    poll_view_until(
        &view,
        vcx,
        Duration::from_secs(8),
        "READY_F31 rendered in pane",
        |v| {
            v.state.daemon_connected
                && v.state.session_by_id(&live_session_id).is_some()
                && v.has_rendered_text("READY_F31")
        },
    );

    // 1. Open terminal search, type a query + Enter + Esc -> ZERO keys leak to live PTY!
    vcx.simulate_keystrokes("cmd-shift-f");
    draw_frame(vcx);
    vcx.simulate_input("READY_F31");
    draw_frame(vcx);
    vcx.simulate_keystrokes("enter");
    draw_frame(vcx);
    assert_eq!(view.read_with(vcx, |v, _| v.term_search.matches.len()), 1);
    vcx.simulate_keystrokes("escape");
    draw_frame(vcx);
    assert!(view.read_with(vcx, |v, _| !v.term_search.open));

    // 2. Commit UTF-8 text via GPUI EntityInputHandler + Enter -> arrives cleanly at live PTY!
    use gpui::EntityInputHandler as _;
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "ㄋㄧˇ", Some(0..3), window, cx);
            v.replace_text_in_range(None, "IME_OK_你好", window, cx);
        });
    });
    draw_frame(vcx);
    vcx.simulate_keystrokes("enter");
    draw_frame(vcx);

    poll_view_until(
        &view,
        vcx,
        Duration::from_secs(6),
        "PTY:IME_OK_你好 rendered in pane",
        |v| v.has_rendered_text("PTY:IME_OK_你好"),
    );

    // Confirm zero leaked search keystrokes ever reached the PTY!
    assert!(
        !view.read_with(vcx, |v, _| v.has_rendered_text("PTY:READY_F31")),
        "search bar keystrokes must NEVER leak into the live PTY"
    );

    drop(view);
    daemon.shutdown();
    sandbox.assert_no_leaks().expect("zero process leaks");
}

#[gpui::test]
fn gui_regression_f33_palette_registry_custom_keymap_conflicts_and_reset(cx: &mut TestAppContext) {
    use crate::keymap::{ActionRegistry, EffectiveKeymap, KeyChord, ShortcutAction};

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.state_dir().join("layout-f33.json");
    let keymap_path = sandbox.state_dir().join("keymap-f33.json");
    let (view, cx) = open_test_view_with_keymap(
        cx,
        sandbox_paths(&sandbox),
        Some(layout_path),
        Some(keymap_path.clone()),
    );

    // 1. Open Command Palette (Cmd+Shift+P) -> verify actions come directly from ActionRegistry
    //    with context, parameter hints, and live effective shortcut badges.
    cx.simulate_keystrokes("cmd-shift-p");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.palette.open));
    require_bounds(cx, "workspace-palette-input");

    let all_palette_actions = view.read_with(cx, |v, _| v.palette_action_results(""));
    assert_eq!(all_palette_actions.len(), ActionRegistry::all().len());
    let split_right = all_palette_actions
        .iter()
        .find(|item| item.title == "Split Right")
        .expect("Split Right in palette");
    assert_eq!(split_right.badge, "⌘D");
    assert!(split_right.detail.contains("Terminal"));
    assert!(split_right.detail.contains("pane.split_right"));
    let find_action = all_palette_actions
        .iter()
        .find(|item| item.title == "Find in Terminal")
        .expect("Find in Terminal in palette");
    assert!(find_action.detail.contains("query?: string"));

    // Search by stable action ID and execute via Enter -> splits pane!
    cx.simulate_input("pane.split_right");
    draw_frame(cx);
    cx.simulate_keystrokes("enter");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.palette.open));
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        2
    );
    // Close split back to 1 pane.
    cx.simulate_keystrokes("cmd-w");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        1
    );

    // 2. Open Settings -> Shortcuts tab -> verify non-overlapping layout at 1280x820 and 720x520.
    cx.simulate_keystrokes("cmd-,");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.settings_open));
    click_target(cx, "settings-tab-shortcuts");

    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        let modal = require_bounds(cx, "settings-modal");
        let filter = require_bounds(cx, "settings-keymap-filter");
        let reset = require_bounds(cx, "settings-keymap-reset");
        let close = require_bounds(cx, "settings-close");
        assert!(
            modal.right().as_f32() <= w + 1.0 && modal.bottom().as_f32() <= h + 1.0,
            "settings-modal ({modal:?}) must fit inside {w}x{h}"
        );
        assert!(
            filter.right() <= reset.left(),
            "settings-keymap-filter ({filter:?}) overlapped settings-keymap-reset ({reset:?}) at {w}x{h}"
        );
        assert!(
            close.right().as_f32() <= modal.right().as_f32() + 1.0,
            "settings-close ({close:?}) must stay inside settings-modal ({modal:?}) at {w}x{h}"
        );
    }
    resize_window(cx, 1280.0, 820.0);

    // 3. Filter for `pane.split_right`, click bind badge, record `cmd-shift-r` -> persists & dispatches live!
    cx.simulate_input("pane.split_right");
    draw_frame(cx);
    click_target(cx, "settings-shortcut-bind-pane.split_right");
    assert_eq!(
        view.read_with(cx, |v, _| v.settings_recording_action),
        Some("pane.split_right")
    );
    cx.simulate_keystrokes("cmd-shift-r");
    draw_frame(cx);
    assert_eq!(view.read_with(cx, |v, _| v.settings_recording_action), None);
    assert_eq!(
        view.read_with(cx, |v, _| v.keymap.primary_chord("pane.split_right")),
        Some(KeyChord::parse("cmd+shift+r").unwrap())
    );
    assert!(view.read_with(cx, |v, _| v.keymap.conflicts().is_empty()));

    // Verify persisted to keymap.json on disk.
    let reloaded = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(reloaded.warning.is_none());
    assert_eq!(
        reloaded.keymap.resolve(true, true, false, false, "r"),
        Some(ShortcutAction::SplitRight)
    );

    // Close Settings: old `cmd-d` no longer splits, new `cmd-shift-r` splits live!
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.settings_open));
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        1,
        "old default Cmd+D must not trigger after rebinding"
    );
    cx.simulate_keystrokes("cmd-shift-r");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        2,
        "custom Cmd+Shift+R must dispatch SplitRight live"
    );

    // Command Palette immediately reflects updated effective shortcut badge `⌘⇧R`!
    let updated_results = view.read_with(cx, |v, _| v.palette_action_results("⌘⇧R"));
    assert_eq!(updated_results.len(), 1);
    assert_eq!(updated_results[0].title, "Split Right");
    assert_eq!(updated_results[0].badge, "⌘⇧R");

    // 4. Create a deliberate conflict in Settings (`pane.split_down` -> `cmd-b`, colliding with `workspace.toggle_sidebar`).
    cx.simulate_keystrokes("cmd-w");
    draw_frame(cx);
    cx.simulate_keystrokes("cmd-,");
    draw_frame(cx);
    click_target(cx, "settings-tab-shortcuts");
    // Clear existing filter via backspaces or update filter directly, then type `pane.split_down`.
    view.update(cx, |v, cx| {
        v.settings_keymap_filter.clear();
        cx.notify();
    });
    draw_frame(cx);
    cx.simulate_input("pane.split_down");
    draw_frame(cx);
    click_target(cx, "settings-shortcut-bind-pane.split_down");
    cx.simulate_keystrokes("cmd-b");
    draw_frame(cx);

    assert_eq!(view.read_with(cx, |v, _| v.keymap.conflicts().len()), 1);
    require_bounds(cx, "settings-keymap-conflicts");

    // 5. Click "Reset Defaults" -> restores all defaults, clears conflicts, updates disk!
    click_target(cx, "settings-keymap-reset");
    assert!(view.read_with(cx, |v, _| v.keymap.conflicts().is_empty()));
    assert!(!view.read_with(cx, |v, _| v.keymap.has_overrides()));
    assert!(
        query_bounds("settings-keymap-conflicts").is_none(),
        "conflict banner must disappear after Reset Defaults"
    );
    let after_reset = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(!after_reset.keymap.has_overrides());

    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        2,
        "default Cmd+D must work again after Reset Defaults"
    );

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f33_malformed_keymap_fallback_preserves_file_and_warns(cx: &mut TestAppContext) {
    use crate::keymap::EffectiveKeymap;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let keymap_path = sandbox.state_dir().join("broken-keymap.json");
    let broken_payload = "{ not valid json ::: keep untouched";
    std::fs::write(&keymap_path, broken_payload).expect("write broken keymap");

    let (view, cx) =
        open_test_view_with_keymap(cx, sandbox_paths(&sandbox), None, Some(keymap_path.clone()));

    // App boots cleanly with defaults + non-fatal warning, leaving broken file untouched.
    assert_eq!(
        view.read_with(cx, |v, _| v.keymap.clone()),
        EffectiveKeymap::defaults()
    );
    assert!(view.read_with(cx, |v, _| v.keymap_warning.is_some()));
    assert_eq!(
        std::fs::read_to_string(&keymap_path).expect("read broken file"),
        broken_payload
    );

    // Default shortcuts still work cleanly (Cmd+D splits; bare Cmd+F stays unbound).
    cx.simulate_keystrokes("cmd-f");
    draw_frame(cx);
    assert!(!view.read_with(cx, |v, _| v.term_search.open));
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.all_pane_ids().len()),
        2
    );

    // Open Settings -> warning summary visible on Workspace tab, detailed banner on Shortcuts tab.
    cx.simulate_keystrokes("cmd-,");
    draw_frame(cx);
    require_bounds(cx, "settings-keymap-warning-summary");
    click_target(cx, "settings-tab-shortcuts");
    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        require_bounds(cx, "settings-keymap-warning");
        let modal = require_bounds(cx, "settings-modal");
        assert!(
            modal.right().as_f32() <= w + 1.0 && modal.bottom().as_f32() <= h + 1.0,
            "warning settings modal ({modal:?}) must fit inside {w}x{h}"
        );
    }

    // Broken file is STILL untouched until user explicitly clicks Reset Defaults!
    assert_eq!(
        std::fs::read_to_string(&keymap_path).expect("still untouched"),
        broken_payload
    );

    click_target(cx, "settings-keymap-reset");
    assert!(view.read_with(cx, |v, _| v.keymap_warning.is_none()));
    assert!(query_bounds("settings-keymap-warning").is_none());
    let reloaded = EffectiveKeymap::load_from_path(&keymap_path);
    assert!(reloaded.warning.is_none());
    assert!(!reloaded.keymap.has_overrides());

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f32_drop_and_clipboard_image_preview_cancel_confirm_and_layout(
    cx: &mut TestAppContext,
) {
    use gpui::{ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat};

    use crate::SplitAxis;
    use crate::media::format_paths_for_terminal;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Split workspace into two panes: pane1 (LEAD_ID, normal paste) and pane2 (WORKER_ID,
    // bracketed paste + mouse wheel tracking enabled).
    let (pane1, pane2) = view.update(cx, |v, cx| {
        let p1 = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(p1, Some(LEAD_ID.to_owned()));
        v.state.live_panes.insert(p1, LEAD_ID.to_owned());

        let p2 = v.state.layout.split_focused(SplitAxis::Horizontal);
        v.state
            .layout
            .assign_session_to_pane(p2, Some(WORKER_ID.to_owned()));
        v.state.live_panes.insert(p2, WORKER_ID.to_owned());
        v.ensure_pane_runtimes();
        v.panes
            .get_mut(&p2)
            .expect("pane2 runtime")
            .grid
            .feed(b"\x1b[?2004h\x1b[?1000h\x1b[?1006h");
        // Focus pane1 so dropping onto pane2 proves pane-targeted drop routing.
        v.state.layout.focus_pane(p1);
        cx.notify();
        (p1, p2)
    });
    draw_frame(cx);

    let drop_paths = vec![
        PathBuf::from("/tmp/My Docs/it's $HOME `id`.txt"),
        PathBuf::from("/tmp/測試 截圖 (1)*?[a].png"),
    ];
    let expected_escaped = format_paths_for_terminal(&drop_paths).expect("escape drop paths");

    // 1. Simulate drag-and-drop onto pane2 (not the currently focused pane1).
    let pane2_bounds = require_bounds(cx, &format!("term-scroll-{}", pane2.0));
    cx.simulate_event(FileDropEvent::Entered {
        position: pane2_bounds.center(),
        paths: ExternalPaths(drop_paths.clone().into()),
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: pane2_bounds.center(),
    });
    draw_frame(cx);

    // Preview must target pane2 (`WORKER_ID`) and send ZERO bytes until confirmed.
    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste
            .as_ref()
            .is_some_and(|p| p.target.pane_id == pane2 && p.target.session_id == WORKER_ID)
    }));
    assert!(view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().is_empty()));

    // Verify compact non-overlapping preview layout at 1280x820 and 720x520.
    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        let preview = require_bounds(cx, "media-paste-preview");
        let cancel_btn = require_bounds(cx, "media-paste-cancel");
        let confirm_btn = require_bounds(cx, "media-paste-confirm");
        assert!(
            preview.right().as_f32() <= w + 1.0 && preview.bottom().as_f32() <= h + 1.0,
            "media-paste-preview ({preview:?}) must fit inside {w}x{h}"
        );
        assert!(
            cancel_btn.right() <= confirm_btn.left(),
            "media-paste-cancel ({cancel_btn:?}) overlapped media-paste-confirm ({confirm_btn:?}) at {w}x{h}"
        );
    }
    resize_window(cx, 1280.0, 820.0);

    // Wheel and raw keystrokes must NOT leak to PTY while media preview is open.
    let preview_center = require_bounds(cx, "media-paste-preview").center();
    cx.simulate_event(ScrollEvent {
        position: preview_center,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-12.0))),
        ..Default::default()
    });
    cx.simulate_keystrokes("x");
    cx.simulate_keystrokes("cmd-d");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste.is_some()
            && v.sent_raw_inputs.borrow().is_empty()
            && v.panes.values().all(|rt| rt.wheel_accum_y == 0.0)
            && v.state.layout.all_pane_ids().len() == 2
    }));

    // Click Cancel -> closes preview, sends ZERO bytes.
    click_target(cx, "media-paste-cancel");
    assert!(view.read_with(cx, |v, _| v.pending_media_paste.is_none()));
    assert!(query_bounds("media-paste-preview").is_none());
    assert!(view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().is_empty()));

    // 2. Re-drop onto pane2 and click Confirm -> sends bracketed-paste escaped paths to pane2!
    let pane2_bounds = require_bounds(cx, &format!("term-scroll-{}", pane2.0));
    cx.simulate_event(FileDropEvent::Entered {
        position: pane2_bounds.center(),
        paths: ExternalPaths(drop_paths.into()),
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: pane2_bounds.center(),
    });
    draw_frame(cx);
    click_target(cx, "media-paste-confirm");

    let sent = view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().clone());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, pane2);
    let expected_bracketed = format!("\x1b[200~{expected_escaped}\x1b[201~");
    assert_eq!(sent[0].1, expected_bracketed.as_bytes());

    // 3. Clipboard PNG image paste on pane1: stage -> Cancel deletes temp file immediately ->
    // re-paste -> Enter confirms and sends staged PNG path to pane1 -> Drop cleans up temp file!
    view.update(cx, |v, cx| {
        v.sent_raw_inputs.borrow_mut().clear();
        v.state.layout.focus_pane(pane1);
        cx.notify();
    });
    draw_frame(cx);

    let mut png_bytes = Vec::new();
    png_bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_bytes.extend_from_slice(&13u32.to_be_bytes());
    png_bytes.extend_from_slice(b"IHDR");
    png_bytes.extend_from_slice(&32u32.to_be_bytes());
    png_bytes.extend_from_slice(&24u32.to_be_bytes());
    png_bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    cx.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&Image {
            format: ImageFormat::Png,
            bytes: png_bytes.clone(),
            id: 42,
        }));
    });

    cx.simulate_keystrokes("cmd-v");
    draw_frame(cx);
    require_bounds(cx, "media-paste-preview");
    let cancelled_temp_path = view.read_with(cx, |v, _| {
        let pending = v
            .pending_media_paste
            .as_ref()
            .expect("image preview must open");
        assert_eq!(pending.target.pane_id, pane1);
        assert_eq!(pending.staged_temp_paths().len(), 1);
        pending.staged_temp_paths()[0].clone()
    });
    assert!(
        cancelled_temp_path.exists(),
        "staged PNG must exist while preview is open"
    );

    // Press Escape to cancel -> staged PNG must be deleted immediately and zero bytes sent.
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.pending_media_paste.is_none()));
    assert!(
        !cancelled_temp_path.exists(),
        "cancelling image preview must delete newly staged temp file immediately"
    );
    assert!(view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().is_empty()));

    // Re-trigger Cmd+V and press Enter to confirm -> sends staged path to pane1.
    cx.simulate_keystrokes("cmd-v");
    draw_frame(cx);
    let confirmed_temp_path = view.read_with(cx, |v, _| {
        v.pending_media_paste
            .as_ref()
            .expect("re-staged image preview")
            .staged_temp_paths()[0]
            .clone()
    });
    assert!(confirmed_temp_path.exists());
    cx.simulate_keystrokes("enter");
    draw_frame(cx);

    assert!(view.read_with(cx, |v, _| v.pending_media_paste.is_none()));
    assert!(
        confirmed_temp_path.exists(),
        "confirmed staged PNG remains on disk while view is alive so agent can read it"
    );
    let img_sent = view.read_with(cx, |v, _| v.sent_raw_inputs.borrow().clone());
    assert_eq!(img_sent.len(), 1);
    assert_eq!(img_sent[0].0, pane1);
    let sent_str = String::from_utf8(img_sent[0].1.clone()).expect("utf8 path");
    assert!(
        sent_str.contains(&confirmed_temp_path.to_string_lossy().into_owned()),
        "PTY payload must contain staged PNG path: {sent_str}"
    );

    // Explicit shutdown cleanup deletes tracked staged PNG files cleanly.
    assert_eq!(
        view.update(cx, |v, _| v.media_staging.cleanup_all_tracked()),
        1
    );
    assert!(
        !confirmed_temp_path.exists(),
        "cleanup_all_tracked must remove confirmed staged PNG files"
    );
    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f32_oversized_image_and_remote_target_rejection(cx: &mut TestAppContext) {
    use gpui::{ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat};

    use crate::media::MediaPasteError;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Configure small test image limit (512 bytes) on local pane.
    let (local_pane, staging_dir) = view.update(cx, |v, cx| {
        v.media_max_image_bytes = 512;
        let pane = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(pane, Some(LEAD_ID.to_owned()));
        v.state.live_panes.insert(pane, LEAD_ID.to_owned());
        cx.notify();
        (pane, v.media_staging.base_dir().to_path_buf())
    });
    draw_frame(cx);

    // 1. Oversized clipboard image -> shows dismissible error banner, writes zero files, sends zero bytes.
    cx.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&Image {
            format: ImageFormat::Png,
            bytes: vec![0xFF; 1024],
            id: 99,
        }));
    });
    cx.simulate_keystrokes("cmd-v");
    draw_frame(cx);

    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste.is_none()
            && v.sent_raw_inputs.borrow().is_empty()
            && matches!(
                v.media_paste_notice.as_ref().map(|n| &n.error),
                Some(MediaPasteError::ImageTooLarge {
                    bytes: 1024,
                    max_bytes: 512
                })
            )
    }));
    assert!(
        !staging_dir.exists()
            || std::fs::read_dir(&staging_dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(true),
        "oversized image must never write partial files into staging dir"
    );

    // Verify error banner fits cleanly without overlap at 1280x820 and 720x520.
    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        let err_box = require_bounds(cx, "media-paste-error");
        let dismiss_btn = require_bounds(cx, "media-paste-error-dismiss");
        assert!(err_box.right().as_f32() <= w + 1.0 && err_box.bottom().as_f32() <= h + 1.0);
        assert!(dismiss_btn.right().as_f32() <= err_box.right().as_f32() + 1.0);
    }
    resize_window(cx, 1280.0, 820.0);
    click_target(cx, "media-paste-error-dismiss");
    assert!(view.read_with(cx, |v, _| v.media_paste_notice.is_none()));
    assert!(query_bounds("media-paste-error").is_none());

    // 2. Remote Space (`machine = Some("gpu-01")`): both file drop and small valid image paste are blocked.
    let remote_pane = view.update(cx, |v, cx| {
        let (_space, r_pane) = v.state.layout.create_space(
            "Remote GPU".to_owned(),
            Some("gpu-01".to_owned()),
            Some("/srv/work".to_owned()),
        );
        v.state
            .layout
            .assign_session_to_pane(r_pane, Some(WORKER_ID.to_owned()));
        v.state.live_panes.insert(r_pane, WORKER_ID.to_owned());
        cx.notify();
        r_pane
    });
    draw_frame(cx);

    let remote_bounds = require_bounds(cx, &format!("term-scroll-{}", remote_pane.0));
    cx.simulate_event(FileDropEvent::Entered {
        position: remote_bounds.center(),
        paths: ExternalPaths(vec![PathBuf::from("/Users/dev/local-secret.png")].into()),
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: remote_bounds.center(),
    });
    draw_frame(cx);

    require_bounds(cx, "media-paste-error");
    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste.is_none()
            && v.sent_raw_inputs.borrow().is_empty()
            && matches!(
                v.media_paste_notice.as_ref().map(|n| &n.error),
                Some(MediaPasteError::RemoteTargetUnsupported { machine }) if machine == "gpu-01"
            )
    }));

    // Escape dismisses error notice cleanly.
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.media_paste_notice.is_none()));

    // Small valid PNG pasted via Cmd+V into remote pane is ALSO rejected with zero temp files staged.
    cx.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&Image {
            format: ImageFormat::Png,
            bytes: vec![0x89, b'P', b'N', b'G', 0, 1, 2, 3],
            id: 100,
        }));
    });
    cx.simulate_keystrokes("cmd-v");
    draw_frame(cx);
    require_bounds(cx, "media-paste-error");
    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste.is_none()
            && v.sent_raw_inputs.borrow().is_empty()
            && v.media_staging.tracked_paths().is_empty()
            && matches!(
                v.media_paste_notice.as_ref().map(|n| &n.error),
                Some(MediaPasteError::RemoteTargetUnsupported { machine }) if machine == "gpu-01"
            )
    }));

    // 3. Remote-labeled session inside a local Space is also guarded.
    view.update(cx, |v, cx| {
        v.dismiss_media_paste_notice();
        assert!(v.state.layout.select_space(0));
        if let Some(session) = v
            .state
            .sessions
            .iter_mut()
            .find(|s| s.id.as_str() == LEAD_ID)
        {
            session
                .labels
                .insert("machine".to_owned(), "prod-cluster".to_owned());
        }
        v.state.layout.focus_pane(local_pane);
        cx.notify();
    });
    draw_frame(cx);
    cx.simulate_keystrokes("cmd-v");
    draw_frame(cx);
    require_bounds(cx, "media-paste-error");
    assert!(view.read_with(cx, |v, _| {
        v.pending_media_paste.is_none()
            && v.sent_raw_inputs.borrow().is_empty()
            && matches!(
                v.media_paste_notice.as_ref().map(|n| &n.error),
                Some(MediaPasteError::RemoteTargetUnsupported { machine }) if machine == "prod-cluster"
            )
    }));

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f34_preferences_live_preview_cancel_save_and_restart_reload(
    cx: &mut TestAppContext,
) {
    use crate::preferences::{AppPreferences, NotificationSound};
    use crate::theme::ThemePreset;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.state_dir().join("layout-f34.json");
    let prefs_path = sandbox.state_dir().join("preferences-f34.json");
    let (view, vcx) = open_test_view_with_preferences(
        cx,
        sandbox_paths(&sandbox),
        Some(layout_path.clone()),
        None,
        Some(prefs_path.clone()),
    );
    seed_populated_view(&view, vcx);

    let (base_font_size, base_line_h, base_char_w) = view.read_with(vcx, |v, _| {
        assert_eq!(v.theme(), ThemePreset::BlackGold.palette());
        (
            v.terminal_font_size,
            v.terminal_line_height,
            v.terminal_char_width,
        )
    });

    // 1. Open Settings -> Appearance tab -> check non-overlapping bounds at 1280x820 and 720x520.
    vcx.simulate_keystrokes("cmd-,");
    draw_frame(vcx);
    assert!(view.read_with(vcx, |v, _| v.settings_open));
    click_target(vcx, "settings-tab-appearance");

    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(vcx, w, h);
        let modal = require_bounds(vcx, "settings-modal");
        let reset = require_bounds(vcx, "settings-prefs-reset");
        let cancel = require_bounds(vcx, "settings-prefs-cancel");
        let save = require_bounds(vcx, "settings-prefs-save");
        let close = require_bounds(vcx, "settings-close");
        assert!(
            modal.right().as_f32() <= w + 1.0 && modal.bottom().as_f32() <= h + 1.0,
            "Appearance settings-modal ({modal:?}) must fit inside {w}x{h}"
        );
        assert!(
            reset.right() <= cancel.left() && cancel.right() <= save.left(),
            "Footer buttons overlapped at {w}x{h}: reset={reset:?}, cancel={cancel:?}, save={save:?}"
        );
        assert!(
            close.right().as_f32() <= modal.right().as_f32() + 1.0,
            "settings-close must stay inside modal at {w}x{h}"
        );
    }
    resize_window(vcx, 1280.0, 820.0);

    // 2. Edit theme, typography, scroll, sound, and notifications -> instant live preview!
    click_target(vcx, "settings-theme-paper_light");
    click_target(vcx, "settings-font-preset-3"); // Menlo
    click_target(vcx, "settings-font-size-inc");
    click_target(vcx, "settings-font-size-inc");
    click_target(vcx, "settings-line-height-inc");
    click_target(vcx, "settings-line-height-inc");
    click_target(vcx, "settings-cell-width-inc");
    click_target(vcx, "settings-cell-width-inc");
    // Scroll Appearance body to reach Scroll & Notification controls cleanly.
    view.update(vcx, |v, cx| {
        v.settings_appearance_scroll.scroll_to_bottom();
        cx.notify();
    });
    draw_frame(vcx);
    click_target(vcx, "settings-scroll-lines-inc");
    click_target(vcx, "settings-scroll-lines-inc");
    click_target(vcx, "settings-natural-scroll");
    click_target(vcx, "settings-sound-glass");
    click_target(vcx, "settings-notify-complete");
    click_target(vcx, "settings-notify-focused");

    view.read_with(vcx, |v, _| {
        let active = v.prefs_session.active();
        assert!(v.prefs_session.is_dirty());
        assert_eq!(active.theme_id, ThemePreset::PaperLight);
        assert_eq!(v.theme(), ThemePreset::PaperLight.palette());
        assert_eq!(active.font_family, "Menlo");
        assert_eq!(v.terminal_font_family.as_ref(), "Menlo");
        assert_eq!(v.terminal_font_size, base_font_size + 2.0);
        assert!(v.terminal_line_height > base_line_h);
        assert!(v.terminal_char_width > base_char_w);
        assert_eq!(active.scroll_lines_per_tick, 5);
        assert!(!active.natural_scroll);
        assert_eq!(active.sound_preset, NotificationSound::Glass);
        assert!(active.notify_on_complete);
        assert!(active.notify_when_focused);
    });
    assert!(
        !prefs_path.exists(),
        "live preview must NEVER write preferences.json before Save"
    );

    // 3. Click Cancel -> closes Settings, reverts live UI cleanly, writes NOTHING to disk!
    click_target(vcx, "settings-prefs-cancel");
    view.read_with(vcx, |v, _| {
        assert!(!v.settings_open);
        assert!(!v.prefs_session.is_dirty());
        assert_eq!(v.prefs_session.active(), &AppPreferences::default());
        assert_eq!(v.theme(), ThemePreset::BlackGold.palette());
        assert_eq!(v.terminal_font_size, base_font_size);
        assert_eq!(v.terminal_line_height, base_line_h);
        assert!((v.terminal_char_width - base_char_w).abs() < 0.05);
    });
    assert!(
        !prefs_path.exists(),
        "Cancel must not create or mutate preferences.json on disk"
    );

    // 4. Re-open Settings -> Reset Defaults preview test -> edit -> Save -> persists & reloads!
    vcx.simulate_keystrokes("cmd-,");
    draw_frame(vcx);
    click_target(vcx, "settings-tab-appearance");
    view.update(vcx, |v, cx| {
        v.settings_appearance_scroll
            .set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    });
    draw_frame(vcx);
    click_target(vcx, "settings-theme-nord");
    assert_eq!(
        view.read_with(vcx, |v, _| v.prefs_session.active().theme_id),
        ThemePreset::Nord
    );
    click_target(vcx, "settings-prefs-reset");
    assert_eq!(
        view.read_with(vcx, |v, _| v.prefs_session.active().theme_id),
        ThemePreset::BlackGold
    );

    click_target(vcx, "settings-theme-solarized_dark");
    click_target(vcx, "settings-font-preset-3"); // Menlo
    click_target(vcx, "settings-font-size-inc");
    click_target(vcx, "settings-font-size-inc");
    click_target(vcx, "settings-font-size-inc"); // 16px
    click_target(vcx, "settings-line-height-inc");
    click_target(vcx, "settings-line-height-inc");
    click_target(vcx, "settings-line-height-inc"); // 1.50x
    click_target(vcx, "settings-cell-width-inc");
    click_target(vcx, "settings-cell-width-inc"); // 1.10x
    view.update(vcx, |v, cx| {
        v.settings_appearance_scroll.scroll_to_bottom();
        cx.notify();
    });
    draw_frame(vcx);
    click_target(vcx, "settings-scroll-lines-inc"); // 4
    click_target(vcx, "settings-sound-ping");
    click_target(vcx, "settings-notify-complete");

    click_target(vcx, "settings-prefs-save");
    assert!(!view.read_with(vcx, |v, _| v.settings_open));
    assert!(prefs_path.exists(), "Save must persist preferences.json");

    let on_disk = AppPreferences::load_from_path(&prefs_path);
    assert!(on_disk.warning.is_none());
    assert_eq!(on_disk.preferences.theme_id, ThemePreset::SolarizedDark);
    assert_eq!(on_disk.preferences.font_family, "Menlo");
    assert_eq!(on_disk.preferences.font_size_px, 16.0);
    assert_eq!(on_disk.preferences.line_height_multiplier, 1.50);
    assert_eq!(on_disk.preferences.cell_width_scale, 1.10);
    assert_eq!(on_disk.preferences.scroll_lines_per_tick, 4);
    assert_eq!(on_disk.preferences.sound_preset, NotificationSound::Ping);
    assert!(on_disk.preferences.notify_on_complete);

    drop(view);

    // 5. Simulate fresh app restart -> preferences reload cleanly on new view initialization!
    let (restarted, vcx2) = open_test_view_with_preferences(
        cx,
        sandbox_paths(&sandbox),
        Some(layout_path),
        None,
        Some(prefs_path),
    );
    restarted.read_with(vcx2, |v, _| {
        assert!(v.preferences_warning.is_none());
        assert_eq!(v.theme(), ThemePreset::SolarizedDark.palette());
        assert_eq!(v.terminal_font_family.as_ref(), "Menlo");
        assert_eq!(v.terminal_font_size, 16.0);
        assert!(v.terminal_line_height > base_line_h);
        assert!(v.terminal_char_width > base_char_w);
        assert_eq!(v.prefs_session.saved(), &on_disk.preferences);
    });

    drop(restarted);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f64_black_gold_preview_cancel_and_save(cx: &mut TestAppContext) {
    use crate::theme::ThemePreset;
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let path = sandbox.state_dir().join("preferences-f64.json");
    let saved = r#"{"theme_id":"midnight"}"#;
    std::fs::write(&path, saved).expect("save existing Midnight preference");
    let (view, vcx) = open_test_view_with_preferences(
        cx,
        sandbox_paths(&sandbox),
        None,
        None,
        Some(path.clone()),
    );
    seed_populated_view(&view, vcx);
    for (w, h, action) in [(720., 520., "cancel"), (1280., 820., "save")] {
        assert_eq!(
            view.read_with(vcx, |v, _| v.theme()),
            ThemePreset::Midnight.palette()
        );
        resize_window(vcx, w, h);
        vcx.simulate_keystrokes("cmd-,");
        draw_frame(vcx);
        click_target(vcx, "settings-tab-appearance");
        click_target(vcx, "settings-theme-black_gold");
        assert_eq!(
            view.read_with(vcx, |v, _| v.theme()),
            ThemePreset::BlackGold.palette()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        click_target(vcx, &format!("settings-prefs-{action}"));
        if action == "cancel" {
            assert_eq!(
                view.read_with(vcx, |v, _| v.theme()),
                ThemePreset::Midnight.palette()
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        }
    }
    drop(view);
    let (restarted, vcx) =
        open_test_view_with_preferences(cx, sandbox_paths(&sandbox), None, None, Some(path));
    assert_eq!(
        restarted.read_with(vcx, |v, _| v.theme()),
        ThemePreset::BlackGold.palette()
    );
    drop(restarted);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f29_peek_pin_close_preserves_input_and_never_kills_process(
    cx: &mut TestAppContext,
) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    // Assign short addresses (`t1`..`t4`) to our seeded sessions.
    let main_pane = view.update(cx, |v, cx| {
        for (idx, session) in v.state.sessions.iter_mut().enumerate() {
            session.address = Some(format!("t{}", idx + 1));
        }
        v.sent_raw_inputs.borrow_mut().clear();
        v.sent_kill_targets.borrow_mut().clear();
        cx.notify();
        v.state.layout.focused_pane_id()
    });
    draw_frame(cx);

    // 1. Background/Parked badge & sidebar section render for unpaned sessions.
    require_bounds(cx, "ws-bg-jobs-btn");
    require_bounds(cx, "sidebar-bg-section");
    require_bounds(cx, &format!("sidebar-bg-job-{WORKER_ID}"));

    // 2. Click background job row -> opens non-intrusive Peek panel for WORKER_ID.
    click_target(cx, &format!("sidebar-bg-job-{WORKER_ID}"));
    view.update(cx, |v, cx| {
        assert!(v.peek.open);
        assert!(!v.peek.pinned);
        assert_eq!(v.peek.session_id.as_deref(), Some(WORKER_ID));
        v.peek
            .apply_snapshot(WORKER_ID, "worker boot\nrunning migration...", 1_000);
        cx.notify();
    });
    draw_frame(cx);

    // 3. Non-overlapping bounds at BOTH 1280x820 and 720x520.
    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        let panel = require_bounds(cx, "peek-panel");
        let pin = require_bounds(cx, "peek-pin");
        let close = require_bounds(cx, "peek-close");
        let output = require_bounds(cx, "peek-output");
        let park = require_bounds(cx, "peek-park");
        let to_split = require_bounds(cx, "peek-to-split");
        let to_tab = require_bounds(cx, "peek-to-tab");

        assert!(
            panel.left().as_f32() >= 0.0
                && panel.top().as_f32() >= 0.0
                && panel.right().as_f32() <= w + 1.0
                && panel.bottom().as_f32() <= h + 1.0,
            "peek-panel ({panel:?}) must stay inside {w}x{h}"
        );
        assert!(
            pin.right() <= close.left(),
            "peek-pin ({pin:?}) overlapped peek-close ({close:?}) at {w}x{h}"
        );
        assert!(
            park.right() <= to_split.left() && to_split.right() <= to_tab.left(),
            "peek footer buttons overlapped at {w}x{h}: park={park:?}, split={to_split:?}, tab={to_tab:?}"
        );
        assert!(
            output.bottom() <= park.top(),
            "peek-output ({output:?}) overlapped footer ({park:?}) at {w}x{h}"
        );
    }
    resize_window(cx, 1280.0, 820.0);

    // 4. Wheel scroll over peek-panel MUST NOT leak to the underlying terminal pane.
    view.update(cx, |v, _| {
        v.panes
            .get_mut(&main_pane)
            .unwrap()
            .grid
            .feed(b"\x1b[?1000h\x1b[?1006h");
    });
    let panel_bounds = require_bounds(cx, "peek-panel");
    cx.simulate_event(ScrollEvent {
        position: panel_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-12.0))),
        ..Default::default()
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.panes[&main_pane].wheel_accum_y),
        0.0,
        "wheel scroll over peek-panel must not leak into underlying terminal"
    );

    // 5. Typing while unpinned Peek is open MUST keep flowing into the focused main terminal.
    view.update(cx, |v, _| v.sent_raw_inputs.borrow_mut().clear());
    cx.simulate_keystrokes("a b c");
    draw_frame(cx);
    let typed_while_open: Vec<u8> = view.read_with(cx, |v, _| {
        v.sent_raw_inputs
            .borrow()
            .iter()
            .filter(|(pid, _)| *pid == main_pane)
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect()
    });
    assert_eq!(
        typed_while_open, b"abc",
        "opening Peek must NEVER steal main terminal keyboard input"
    );

    // 6. Toggle Pin -> click outside on main pane & switch tab -> pinned Peek STAYS OPEN.
    click_target(cx, "peek-pin");
    assert!(view.read_with(cx, |v, _| v.peek.open && v.peek.pinned));

    let pane_bounds = view.read_with(cx, |v, _| v.panes[&main_pane].scroll_handle.bounds());
    // Click top-left of main pane (well outside bottom-right peek-panel).
    cx.simulate_click(
        point(
            pane_bounds.origin.x + px(24.0),
            pane_bounds.origin.y + px(24.0),
        ),
        Modifiers::none(),
    );
    draw_frame(cx);
    assert!(
        view.read_with(cx, |v, _| v.peek.open && v.peek.pinned),
        "pinned Peek must remain open after clicking outside"
    );

    // Typing while pinned Peek is open continues reaching the main terminal.
    view.update(cx, |v, _| v.sent_raw_inputs.borrow_mut().clear());
    cx.simulate_keystrokes("x y");
    draw_frame(cx);
    let typed_while_pinned: Vec<u8> = view.read_with(cx, |v, _| {
        v.sent_raw_inputs
            .borrow()
            .iter()
            .filter(|(pid, _)| *pid == main_pane)
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect()
    });
    assert_eq!(typed_while_pinned, b"xy");

    // 7. Unpin -> click outside -> unpinned Peek auto-dismisses.
    click_target(cx, "peek-pin");
    assert!(view.read_with(cx, |v, _| v.peek.open && !v.peek.pinned));
    cx.simulate_click(
        point(
            pane_bounds.origin.x + px(24.0),
            pane_bounds.origin.y + px(24.0),
        ),
        Modifiers::none(),
    );
    draw_frame(cx);
    assert!(
        view.read_with(cx, |v, _| !v.peek.open),
        "unpinned Peek must auto-dismiss on outside click"
    );

    // 8. Re-open via shortcut (`cmd-shift-k`), dismiss with `Esc`, then re-open, pin, and close
    //    via `peek-close` -> main terminal still receives keystrokes and ZERO kills sent!
    cx.simulate_keystrokes("cmd-shift-k");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| v.peek.open));
    cx.simulate_keystrokes("escape");
    draw_frame(cx);
    assert!(view.read_with(cx, |v, _| !v.peek.open));

    cx.simulate_keystrokes("cmd-shift-k");
    draw_frame(cx);
    click_target(cx, "peek-pin");
    click_target(cx, "peek-close");
    assert!(view.read_with(cx, |v, _| !v.peek.open));

    view.update(cx, |v, _| v.sent_raw_inputs.borrow_mut().clear());
    cx.simulate_keystrokes("z");
    draw_frame(cx);
    view.read_with(cx, |v, _| {
        let bytes: Vec<u8> = v
            .sent_raw_inputs
            .borrow()
            .iter()
            .filter(|(pid, _)| *pid == main_pane)
            .flat_map(|(_, b)| b.iter().copied())
            .collect();
        assert_eq!(
            bytes, b"z",
            "main terminal must remain focused after closing Peek"
        );
        assert!(
            v.sent_kill_targets.borrow().is_empty(),
            "opening/pinning/closing Peek must NEVER send BackendCommand::Kill"
        );
    });

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f29_promote_to_split_promote_to_tab_and_park_session(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let layout_path = sandbox.state_dir().join("layout-f29.json");
    WorkspaceLayout::default()
        .save_to_path(&layout_path)
        .expect("init layout");

    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), Some(layout_path.clone()));
    seed_populated_view(&view, cx);

    let initial_pane = view.update(cx, |v, cx| {
        v.sent_kill_targets.borrow_mut().clear();
        cx.notify();
        v.state.layout.focused_pane_id()
    });
    draw_frame(cx);

    // 1. Open Peek on WORKER_ID and promote to Split (`peek-to-split`).
    click_target(cx, &format!("sidebar-bg-job-{WORKER_ID}"));
    require_bounds(cx, "peek-panel");
    click_target(cx, "peek-to-split");

    view.read_with(cx, |v, _| {
        assert!(!v.peek.open, "unpinned peek closes after promote to split");
        assert_eq!(v.state.layout.active_tab().pane_count(), 2);
        assert_eq!(
            v.state.layout.session_for_pane(initial_pane),
            Some(LEAD_ID),
            "existing pane must remain intact after promote to split"
        );
        assert_eq!(
            v.state.layout.active_session_id(),
            Some(WORKER_ID),
            "promoted split pane must mount WORKER_ID and take focus"
        );
        assert!(v.sent_kill_targets.borrow().is_empty());
    });

    // 2. Open Peek on BETA_ID and promote to Tab (`peek-to-tab`).
    click_target(cx, &format!("sidebar-bg-job-{BETA_ID}"));
    require_bounds(cx, "peek-panel");
    click_target(cx, "peek-to-tab");

    view.read_with(cx, |v, _| {
        assert!(!v.peek.open);
        assert_eq!(v.state.layout.tabs().len(), 2);
        assert_eq!(v.state.layout.active_tab_index(), 1);
        assert_eq!(v.state.layout.active_session_id(), Some(BETA_ID));
        assert_eq!(
            v.state.layout.tabs()[0].pane_count(),
            2,
            "original split tab must remain intact"
        );
        assert!(v.sent_kill_targets.borrow().is_empty());
    });

    // 3. Park active session BETA_ID -> detached without killing process, persisted in layout.json,
    //    and immediately visible in the Background & Parked sidebar tray!
    view.update(cx, |v, cx| {
        v.park_focused_session();
        cx.notify();
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert!(v.state.layout.is_session_parked(BETA_ID));
        assert!(v.state.layout.find_pane_by_session(BETA_ID).is_none());
        assert!(
            v.sent_kill_targets.borrow().is_empty(),
            "parking a session must NEVER kill its OS process"
        );
    });
    require_bounds(cx, &format!("sidebar-bg-job-{BETA_ID}"));

    let persisted = WorkspaceLayout::load_from_path(&layout_path);
    assert!(persisted.persist);
    assert!(
        persisted.layout.is_session_parked(BETA_ID),
        "parked_session_ids must persist across layout.json reloads"
    );

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f29_in_terminal_address_jump_peeks_unpaned_and_focuses_mounted(
    cx: &mut TestAppContext,
) {
    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);
    seed_populated_view(&view, cx);

    let (pane1, pane2) = view.update(cx, |v, cx| {
        // Assign deterministic short addresses: LEAD=t1, WORKER=t2 (unpaned), BETA=t3 (mounted in tab 2).
        for session in &mut v.state.sessions {
            session.address = match session.id.as_str() {
                LEAD_ID => Some("t1".to_owned()),
                WORKER_ID => Some("t2".to_owned()),
                BETA_ID => Some("t3".to_owned()),
                SOLO_ID => Some("t4".to_owned()),
                _ => None,
            };
        }
        let p1 = v.state.layout.focused_pane_id();
        let (_, p2) = v.state.layout.new_tab(None);
        v.state
            .layout
            .assign_session_to_pane(p2, Some(BETA_ID.to_owned()));
        v.state.live_panes.insert(p2, BETA_ID.to_owned());
        assert!(v.state.layout.select_tab(0));
        v.state.layout.focus_pane(p1);

        let rt = v.pane_runtime_mut(p1);
        rt.grid.reset();
        rt.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        // Line 0: "Check t2 and mounted t3 now"
        //         01234567890123456789012
        //         `t2` is at cols 6..8, `t3` is at cols 21..23
        rt.grid.feed(b"Check t2 and mounted t3 now\r\n");
        v.sent_kill_targets.borrow_mut().clear();
        cx.notify();
        (p1, p2)
    });
    draw_frame(cx);

    let (char_w, line_h, term_origin, offset_y, target_line_idx) = view.read_with(cx, |v, _| {
        let rt = &v.panes[&pane1];
        let bounds = rt.scroll_handle.bounds();
        let line_idx = rt
            .grid
            .rendered_lines()
            .iter()
            .position(|l| crate::terminal::line_plain_text(l).contains("Check t2 and mounted t3"))
            .expect("address line rendered");
        (
            v.terminal_char_width,
            v.terminal_line_height,
            bounds.origin,
            rt.scroll_handle.offset().y.as_f32(),
            line_idx,
        )
    });
    let pad = crate::terminal::TERMINAL_PADDING_PX;

    // 1. Cmd+Click on `t2` (unpaned background session) -> opens Peek panel on WORKER_ID!
    let t2_pos = point(
        term_origin.x + px(pad + 6.5 * char_w),
        term_origin.y + px(pad + (target_line_idx as f32 + 0.5) * line_h + offset_y),
    );
    cx.simulate_event(MouseDownEvent {
        position: t2_pos,
        button: MouseButton::Left,
        modifiers: Modifiers::command(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: t2_pos,
        button: MouseButton::Left,
        modifiers: Modifiers::command(),
        click_count: 1,
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert!(
            v.peek.open,
            "expected Cmd+Click on t2 to open peek; peek={:?} banner={:?} term_origin={:?} offset_y={offset_y} line={target_line_idx} t2_pos={t2_pos:?} scroll_bounds={:?}",
            v.peek,
            v.state.status_banner,
            term_origin,
            v.panes[&pane1].scroll_handle.bounds()
        );
    });
    require_bounds(cx, "peek-panel");
    view.read_with(cx, |v, _| {
        assert!(v.peek.open);
        assert_eq!(v.peek.session_id.as_deref(), Some(WORKER_ID));
        assert_eq!(
            v.state.layout.focused_pane_id(),
            pane1,
            "peeking an unpaned address must keep the main pane focused"
        );
    });

    // 2. Cmd+Click on `t3` (already mounted in tab 2) -> focuses tab 2 / pane2 & dismisses unpinned peek!
    let t3_pos = point(
        term_origin.x + px(pad + 21.5 * char_w),
        term_origin.y + px(pad + (target_line_idx as f32 + 0.5) * line_h + offset_y),
    );
    cx.simulate_event(MouseDownEvent {
        position: t3_pos,
        button: MouseButton::Left,
        modifiers: Modifiers::command(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: t3_pos,
        button: MouseButton::Left,
        modifiers: Modifiers::command(),
        click_count: 1,
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert!(
            !v.peek.open,
            "unpinned peek dismisses when jumping to a mounted pane"
        );
        assert_eq!(v.state.layout.focused_pane_id(), pane2);
        assert_eq!(v.state.layout.active_session_id(), Some(BETA_ID));
        assert!(v.sent_kill_targets.borrow().is_empty());
    });

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f34_corrupt_preferences_recovers_warns_and_preserves_file_until_save(
    cx: &mut TestAppContext,
) {
    use crate::preferences::AppPreferences;
    use crate::theme::ThemePreset;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let prefs_path = sandbox.state_dir().join("corrupt-preferences.json");
    let broken_payload = "{ not valid json ::: keep untouched until explicit Save";
    std::fs::write(&prefs_path, broken_payload).expect("write broken preferences");

    let (view, vcx) = open_test_view_with_preferences(
        cx,
        sandbox_paths(&sandbox),
        None,
        None,
        Some(prefs_path.clone()),
    );

    // 1. Boots safely with defaults + non-fatal warning, leaving corrupt file untouched on disk.
    view.read_with(vcx, |v, _| {
        assert_eq!(v.prefs_session.active(), &AppPreferences::default());
        assert_eq!(v.theme(), ThemePreset::BlackGold.palette());
        assert!(v.preferences_warning.is_some());
    });
    assert_eq!(
        std::fs::read_to_string(&prefs_path).expect("read corrupt file"),
        broken_payload
    );

    // 2. Keyboard zoom while corrupt warning is active must NOT overwrite broken preferences.json.
    vcx.simulate_keystrokes("cmd-=");
    draw_frame(vcx);
    assert_eq!(
        std::fs::read_to_string(&prefs_path).expect("still untouched after zoom"),
        broken_payload
    );

    // 3. Open Settings -> summary warning on Workspace tab, detailed warning on Appearance tab,
    //    both fitting cleanly inside 1280x820 and 720x520 without overlapping footer buttons.
    vcx.simulate_keystrokes("cmd-,");
    draw_frame(vcx);
    require_bounds(vcx, "settings-prefs-warning-summary");
    click_target(vcx, "settings-tab-appearance");

    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(vcx, w, h);
        let modal = require_bounds(vcx, "settings-modal");
        let warning = require_bounds(vcx, "settings-prefs-warning");
        let save = require_bounds(vcx, "settings-prefs-save");
        assert!(
            modal.right().as_f32() <= w + 1.0 && modal.bottom().as_f32() <= h + 1.0,
            "corrupt-warning settings modal ({modal:?}) must fit inside {w}x{h}"
        );
        assert!(
            warning.bottom() <= save.top(),
            "warning banner ({warning:?}) must not overlap save button ({save:?}) at {w}x{h}"
        );
    }
    resize_window(vcx, 1280.0, 820.0);

    // 4. Reset Defaults previews clean defaults while STILL keeping corrupt file untouched on disk!
    click_target(vcx, "settings-prefs-reset");
    assert_eq!(
        std::fs::read_to_string(&prefs_path).expect("still untouched after reset preview"),
        broken_payload
    );

    // 5. Explicit Save repairs preferences.json atomically and clears the warning banner!
    click_target(vcx, "settings-prefs-save");
    assert!(view.read_with(vcx, |v, _| v.preferences_warning.is_none()));
    let repaired = AppPreferences::load_from_path(&prefs_path);
    assert!(repaired.warning.is_none());
    assert_eq!(repaired.preferences, AppPreferences::default());

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f30_cross_space_agent_nav_peek_subagent_and_consistent_read_clearing(
    cx: &mut TestAppContext,
) {
    use crate::attention::UnreadReason;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);

    const SUB_BG_ID: &str = "s-beta-subagent";

    let (pane_s1, pane_s2) = view.update(cx, |v, cx| {
        let p_s1 = v.state.layout.focused_pane_id();
        let (_space2, p_s2) = v.state.layout.create_space(
            "Backend".to_owned(),
            None,
            Some("/tmp/proj-beta".to_owned()),
        );
        assert!(v.state.layout.select_space(0));
        v.state.layout.focus_pane(p_s1);

        v.state
            .layout
            .assign_session_to_pane(p_s1, Some(LEAD_ID.to_owned()));
        v.state
            .layout
            .assign_session_to_pane(p_s2, Some(BETA_ID.to_owned()));
        v.state.live_panes.insert(p_s1, LEAD_ID.to_owned());
        v.state.live_panes.insert(p_s2, BETA_ID.to_owned());

        let lead = make_session(SessionSpec {
            id: LEAD_ID,
            name: "Alpha Lead",
            agent: AgentKind::Claude,
            team: Some((TEAM_ALPHA_ID, "Alpha Team", TeamRole::Lead, None)),
            state: AgentState::Working,
            attention: None,
            cwd: "/tmp/proj-alpha",
            created_at_ms: 1_000,
        });
        let beta = make_session(SessionSpec {
            id: BETA_ID,
            name: "Beta Reviewer",
            agent: AgentKind::Gemini,
            team: Some((TEAM_BETA_ID, "Beta Team", TeamRole::Lead, None)),
            state: AgentState::Working,
            attention: None,
            cwd: "/tmp/proj-beta",
            created_at_ms: 1_200,
        });
        let sub_bg = make_session(SessionSpec {
            id: SUB_BG_ID,
            name: "Beta Subagent",
            agent: AgentKind::Codex,
            team: Some((TEAM_BETA_ID, "Beta Team", TeamRole::Worker, Some(BETA_ID))),
            state: AgentState::Working,
            attention: None,
            cwd: "/tmp/proj-beta",
            created_at_ms: 1_400,
        });
        v.state.apply_sessions(vec![lead, beta, sub_bg]);

        // Unfocused `BETA_ID` finishes in background -> BackgroundDone unread.
        let _ =
            v.state
                .apply_event_with_alert(&wells_protocol::DaemonEvent::SessionStatusChanged {
                    session_id: SessionId::new(BETA_ID),
                    name: Some("Beta Reviewer".to_owned()),
                    previous: AgentStatus {
                        state: AgentState::Working,
                        updated_at_ms: 1_700,
                        ..AgentStatus::default()
                    },
                    current: AgentStatus {
                        state: AgentState::Done,
                        message: Some("Review complete".to_owned()),
                        updated_at_ms: 2_000,
                        ..AgentStatus::default()
                    },
                    timestamp_ms: 2_000,
                });

        // Unfocused background subagent enters Blocked -> NeedsReply unread.
        let _ =
            v.state
                .apply_event_with_alert(&wells_protocol::DaemonEvent::SessionStatusChanged {
                    session_id: SessionId::new(SUB_BG_ID),
                    name: Some("Beta Subagent".to_owned()),
                    previous: AgentStatus {
                        state: AgentState::Working,
                        updated_at_ms: 1_900,
                        ..AgentStatus::default()
                    },
                    current: AgentStatus {
                        state: AgentState::Blocked,
                        message: Some("Need API token".to_owned()),
                        updated_at_ms: 2_100,
                        attention: Some(AttentionInfo {
                            reason: Some("Need API token".to_owned()),
                            choices: vec!["Provide".to_owned()],
                            since_ms: 2_100,
                            inferred: false,
                        }),
                        ..AgentStatus::default()
                    },
                    timestamp_ms: 2_100,
                });

        v.ensure_pane_runtimes();
        cx.notify();
        (p_s1, p_s2)
    });
    draw_frame(cx);

    // Space 2 rollup reflects BOTH mounted `BETA_ID` (unread done) AND its unpaned subagent (`NeedsReply`).
    view.read_with(cx, |v, _| {
        let summaries = v.state.space_summaries();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].unread_count, 0);
        assert_eq!(summaries[1].unread_count, 2);
        assert_eq!(summaries[1].unread_done_count, 1);
        assert_eq!(summaries[1].needs_you_count, 1);
        assert_eq!(
            v.state.attention.unread_reason(BETA_ID),
            Some(UnreadReason::BackgroundDone)
        );
        assert_eq!(
            v.state.attention.unread_reason(SUB_BG_ID),
            Some(UnreadReason::NeedsReply)
        );
    });

    // 1. Cmd+] (`NextAgent`) jumps across Space 0 -> Space 1 (`BETA_ID`) and clears its unread state!
    cx.simulate_keystrokes("cmd-]");
    draw_frame(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.layout.active_space, 1);
        assert_eq!(v.state.layout.focused_pane_id(), pane_s2);
        assert_eq!(v.state.layout.active_session_id(), Some(BETA_ID));
        assert!(!v.peek.open);
        assert!(!v.state.attention.is_unread(BETA_ID));
        let summaries = v.state.space_summaries();
        assert_eq!(summaries[1].unread_done_count, 0);
        assert_eq!(summaries[1].unread_count, 1);
    });

    // 2. Cmd+] again opens F29 Peek on background subagent `SUB_BG_ID` and clears its unread state!
    cx.simulate_keystrokes("cmd-]");
    draw_frame(cx);
    require_bounds(cx, "peek-panel");
    view.read_with(cx, |v, _| {
        assert!(v.peek.open);
        assert_eq!(v.peek.session_id.as_deref(), Some(SUB_BG_ID));
        assert!(!v.state.attention.is_unread(SUB_BG_ID));
        assert_eq!(v.state.attention.unread_count(), 0);
        assert_eq!(v.state.space_summaries()[1].unread_count, 0);
    });

    // 3. Cmd+] wraps around to Space 0 (`LEAD_ID`) and dismisses unpinned Peek!
    cx.simulate_keystrokes("cmd-]");
    draw_frame(cx);
    view.read_with(cx, |v, _| {
        assert!(!v.peek.open);
        assert_eq!(v.state.layout.active_space, 0);
        assert_eq!(v.state.layout.focused_pane_id(), pane_s1);
        assert_eq!(v.state.layout.active_session_id(), Some(LEAD_ID));
    });

    // 4. Cmd+[ (`PreviousAgent`) wraps backward to `SUB_BG_ID` (opens Peek)!
    cx.simulate_keystrokes("cmd-[");
    draw_frame(cx);
    view.read_with(cx, |v, _| {
        assert!(v.peek.open);
        assert_eq!(v.peek.session_id.as_deref(), Some(SUB_BG_ID));
    });

    // 5. Agents Panel Prev/Next buttons also work cleanly and fit 1280x820 and 720x520!
    click_target(cx, "workspace-agents-open");
    for (w, h) in [(1280.0, 820.0), (720.0, 520.0)] {
        resize_window(cx, w, h);
        let dialog = require_bounds(cx, "agents-panel-dialog");
        let prev_btn = require_bounds(cx, "agents-nav-prev");
        let next_btn = require_bounds(cx, "agents-nav-next");
        assert!(
            dialog.right().as_f32() <= w + 1.0 && dialog.bottom().as_f32() <= h + 1.0,
            "agents dialog ({dialog:?}) must fit inside {w}x{h}"
        );
        assert!(
            prev_btn.right() <= next_btn.left() + px(1.0),
            "agents-nav-prev ({prev_btn:?}) must not overlap agents-nav-next ({next_btn:?}) at {w}x{h}"
        );
    }
    resize_window(cx, 1280.0, 820.0);

    click_target(cx, "agents-nav-prev");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.layout.active_space, 1);
        assert_eq!(v.state.layout.active_session_id(), Some(BETA_ID));
    });
    click_target(cx, "agents-panel-close");

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f30_agents_panel_filters_include_subagents_and_notification_jump_clears_unread(
    cx: &mut TestAppContext,
) {
    use crate::attention::UnreadReason;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);

    const SUB_BLOCKED: &str = "s-sub-blocked";
    const SUB_WORKING: &str = "s-sub-working";
    const SUB_DONE: &str = "s-sub-done";

    view.update(cx, |v, cx| {
        let p_s1 = v.state.layout.focused_pane_id();
        let (_s2, p_s2) = v
            .state
            .layout
            .create_space("Space B".to_owned(), None, None);
        assert!(v.state.layout.select_space(0));
        v.state.layout.focus_pane(p_s1);

        v.state
            .layout
            .assign_session_to_pane(p_s1, Some(LEAD_ID.to_owned()));
        v.state
            .layout
            .assign_session_to_pane(p_s2, Some(BETA_ID.to_owned()));
        v.state.live_panes.insert(p_s1, LEAD_ID.to_owned());
        v.state.live_panes.insert(p_s2, BETA_ID.to_owned());

        v.state.apply_sessions(vec![
            make_session(SessionSpec {
                id: LEAD_ID,
                name: "Lead A",
                agent: AgentKind::Claude,
                team: Some((TEAM_ALPHA_ID, "Alpha", TeamRole::Lead, None)),
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/a",
                created_at_ms: 1_000,
            }),
            make_session(SessionSpec {
                id: BETA_ID,
                name: "Lead B",
                agent: AgentKind::Gemini,
                team: Some((TEAM_BETA_ID, "Beta", TeamRole::Lead, None)),
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/b",
                created_at_ms: 1_100,
            }),
            make_session(SessionSpec {
                id: SUB_BLOCKED,
                name: "Sub Blocked",
                agent: AgentKind::Codex,
                team: Some((TEAM_ALPHA_ID, "Alpha", TeamRole::Worker, Some(LEAD_ID))),
                state: AgentState::Blocked,
                attention: Some(AttentionInfo {
                    reason: Some("Approve subagent command?".to_owned()),
                    choices: vec!["y".to_owned()],
                    since_ms: 1_200,
                    inferred: false,
                }),
                cwd: "/tmp/a",
                created_at_ms: 1_200,
            }),
            make_session(SessionSpec {
                id: SUB_WORKING,
                name: "Sub Working",
                agent: AgentKind::Codex,
                team: Some((TEAM_BETA_ID, "Beta", TeamRole::Worker, Some(BETA_ID))),
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/b",
                created_at_ms: 1_300,
            }),
            make_session(SessionSpec {
                id: SUB_DONE,
                name: "Sub Done",
                agent: AgentKind::Codex,
                team: Some((TEAM_BETA_ID, "Beta", TeamRole::Worker, Some(BETA_ID))),
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/b",
                created_at_ms: 1_400,
            }),
        ]);

        // Transition both `BETA_ID` and `SUB_DONE` to Done in background while `LEAD_ID` is focused.
        for (sid, ts) in [(BETA_ID, 2_000u64), (SUB_DONE, 2_100u64)] {
            let _ = v.state.apply_event_with_alert(
                &wells_protocol::DaemonEvent::SessionStatusChanged {
                    session_id: SessionId::new(sid),
                    name: None,
                    previous: AgentStatus {
                        state: AgentState::Working,
                        updated_at_ms: ts - 100,
                        ..AgentStatus::default()
                    },
                    current: AgentStatus {
                        state: AgentState::Done,
                        message: Some("Finished".to_owned()),
                        updated_at_ms: ts,
                        ..AgentStatus::default()
                    },
                    timestamp_ms: ts,
                },
            );
        }
        v.ensure_pane_runtimes();
        cx.notify();
    });
    draw_frame(cx);

    // Open Agents Panel and verify every filter includes matching subagents.
    click_target(cx, "workspace-agents-open");
    require_bounds(cx, "agents-panel-dialog");

    // 1. Needs Reply filter includes `SUB_BLOCKED`.
    click_target(cx, "agents-filter-needs-you");
    require_bounds(cx, &format!("agents-entry-{SUB_BLOCKED}"));
    assert!(query_bounds(&format!("agents-entry-{SUB_WORKING}")).is_none());

    // 2. Working filter includes both `LEAD_ID` and `SUB_WORKING`.
    click_target(cx, "agents-filter-working");
    require_bounds(cx, &format!("agents-entry-{LEAD_ID}"));
    require_bounds(cx, &format!("agents-entry-{SUB_WORKING}"));
    assert!(query_bounds(&format!("agents-entry-{SUB_BLOCKED}")).is_none());

    // 3. Subagents filter shows all 3 subagents and excludes top-level leads.
    click_target(cx, "agents-filter-subagents");
    require_bounds(cx, &format!("agents-entry-{SUB_BLOCKED}"));
    require_bounds(cx, &format!("agents-entry-{SUB_WORKING}"));
    require_bounds(cx, &format!("agents-entry-{SUB_DONE}"));
    assert!(query_bounds(&format!("agents-entry-{LEAD_ID}")).is_none());

    // 4. Unread Done filter shows both `BETA_ID` and `SUB_DONE`; clicking `SUB_DONE` opens Peek
    //    and clears its unread state consistently.
    click_target(cx, "agents-filter-unread-done");
    require_bounds(cx, &format!("agents-entry-{BETA_ID}"));
    require_bounds(cx, &format!("agents-entry-{SUB_DONE}"));
    click_target(cx, &format!("agents-entry-{SUB_DONE}"));

    view.read_with(cx, |v, _| {
        assert!(!v.agents_panel.open);
        assert!(v.peek.open);
        assert_eq!(v.peek.session_id.as_deref(), Some(SUB_DONE));
        assert!(!v.state.attention.is_unread(SUB_DONE));
        assert_eq!(
            v.state.attention.unread_reason(BETA_ID),
            Some(UnreadReason::BackgroundDone)
        );
        assert_eq!(v.state.attention.unread_done_count(), 1);
    });

    // 5. Notification jump to `BETA_ID` switches to Space 1, dismisses unpinned Peek, and clears unread!
    view.update(cx, |v, cx| {
        assert!(v.jump_from_notification(BETA_ID));
        cx.notify();
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert_eq!(v.state.layout.active_space, 1);
        assert_eq!(v.state.layout.active_session_id(), Some(BETA_ID));
        assert!(!v.peek.open);
        assert!(!v.state.attention.is_unread(BETA_ID));
        assert_eq!(v.state.attention.unread_done_count(), 0);
        assert_eq!(v.state.space_summaries()[1].unread_done_count, 0);
    });

    // 6. Global shortcut Cmd+Shift+J (`NextAttentionAgent`) jumps to remaining blocked subagent!
    cx.simulate_keystrokes("cmd-shift-j");
    draw_frame(cx);
    view.read_with(cx, |v, _| {
        assert!(v.peek.open);
        assert_eq!(v.peek.session_id.as_deref(), Some(SUB_BLOCKED));
        assert!(!v.state.attention.is_unread(SUB_BLOCKED));
    });

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn gui_regression_f30_reconnect_deduplicates_notifications_and_preserves_read_state(
    cx: &mut TestAppContext,
) {
    use crate::attention::UnreadReason;

    let mut sandbox = TestSandbox::new().expect("test sandbox");
    let (view, cx) = open_test_view(cx, sandbox_paths(&sandbox), None);

    let (snapshot_after_transitions, snapshot_with_new_event) = view.update(cx, |v, cx| {
        v.window_is_focused = false;
        v.prefs_session.update_saved(|p| {
            p.notifications_enabled = true;
            p.notify_on_needs_you = true;
            p.notify_on_complete = true;
            p.notify_when_focused = true;
        });

        let pane1 = v.state.layout.focused_pane_id();
        v.state
            .layout
            .assign_session_to_pane(pane1, Some(LEAD_ID.to_owned()));
        v.state.live_panes.insert(pane1, LEAD_ID.to_owned());

        let initial = vec![
            make_session(SessionSpec {
                id: LEAD_ID,
                name: "Lead",
                agent: AgentKind::Claude,
                team: None,
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/lead",
                created_at_ms: 1_000,
            }),
            make_session(SessionSpec {
                id: WORKER_ID,
                name: "Worker",
                agent: AgentKind::Codex,
                team: None,
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/worker",
                created_at_ms: 1_100,
            }),
            make_session(SessionSpec {
                id: BETA_ID,
                name: "Beta",
                agent: AgentKind::Gemini,
                team: None,
                state: AgentState::Working,
                attention: None,
                cwd: "/tmp/beta",
                created_at_ms: 1_200,
            }),
        ];
        let (_cleared, boot_alerts) = v.state.reconcile_sessions_with_alerts(initial);
        assert!(boot_alerts.is_empty());
        v.recorded_attention_dispatches.borrow_mut().clear();

        // Deliver two live events while `LEAD_ID` is focused.
        let (_, alert_blocked) =
            v.state
                .apply_event_with_alert(&wells_protocol::DaemonEvent::SessionStatusChanged {
                    session_id: SessionId::new(WORKER_ID),
                    name: Some("Worker".to_owned()),
                    previous: AgentStatus {
                        state: AgentState::Working,
                        updated_at_ms: 1_600,
                        ..AgentStatus::default()
                    },
                    current: AgentStatus {
                        state: AgentState::Blocked,
                        message: Some("Need approval".to_owned()),
                        updated_at_ms: 5_000,
                        attention: Some(AttentionInfo {
                            reason: Some("Need approval".to_owned()),
                            choices: vec!["y".to_owned()],
                            since_ms: 5_000,
                            inferred: false,
                        }),
                        ..AgentStatus::default()
                    },
                    timestamp_ms: 5_000,
                });
        if let Some(alert) = alert_blocked {
            v.dispatch_attention_alert(alert);
        }

        let (_, alert_done) =
            v.state
                .apply_event_with_alert(&wells_protocol::DaemonEvent::SessionStatusChanged {
                    session_id: SessionId::new(BETA_ID),
                    name: Some("Beta".to_owned()),
                    previous: AgentStatus {
                        state: AgentState::Working,
                        updated_at_ms: 1_700,
                        ..AgentStatus::default()
                    },
                    current: AgentStatus {
                        state: AgentState::Done,
                        message: Some("Build green".to_owned()),
                        updated_at_ms: 5_100,
                        ..AgentStatus::default()
                    },
                    timestamp_ms: 5_100,
                });
        if let Some(alert) = alert_done {
            v.dispatch_attention_alert(alert);
        }

        assert_eq!(v.recorded_attention_dispatches.borrow().len(), 2);
        assert_eq!(
            v.state.attention.unread_reason(WORKER_ID),
            Some(UnreadReason::NeedsReply)
        );
        assert_eq!(
            v.state.attention.unread_reason(BETA_ID),
            Some(UnreadReason::BackgroundDone)
        );

        // User reads `BETA_ID` before daemon disconnects!
        assert!(v.state.mark_session_read(BETA_ID));
        assert!(!v.state.attention.is_unread(BETA_ID));

        let same_snapshot = v.state.sessions.clone();
        let mut newer_snapshot = same_snapshot.clone();
        for s in &mut newer_snapshot {
            if s.id.as_str() == BETA_ID {
                s.status.state = AgentState::Blocked;
                s.status.updated_at_ms = 9_000;
                s.status.message = Some("New prompt after reconnect".to_owned());
            }
        }

        cx.notify();
        (same_snapshot, newer_snapshot)
    });
    draw_frame(cx);

    // Simulate disconnect -> reconnect with IDENTICAL SessionList snapshot!
    view.update(cx, |v, cx| {
        v.state.on_daemon_disconnected();
        v.state.daemon_connected = true;
        let (_cleared, replay_alerts) = v
            .state
            .reconcile_sessions_with_alerts(snapshot_after_transitions);
        for alert in replay_alerts {
            v.dispatch_attention_alert(alert);
        }
        cx.notify();
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert_eq!(
            v.recorded_attention_dispatches.borrow().len(),
            2,
            "reconnect replay with identical SessionList must emit 0 duplicate notifications"
        );
        assert!(
            !v.state.attention.is_unread(BETA_ID),
            "previously read session must stay read across reconnect"
        );
        assert_eq!(
            v.state.attention.unread_reason(WORKER_ID),
            Some(UnreadReason::NeedsReply),
            "still-unread session keeps unread state across reconnect"
        );
    });

    // Now simulate another reconnect where `BETA_ID` has a GENUINELY NEW transition (updated_at_ms = 9000).
    view.update(cx, |v, cx| {
        v.state.on_daemon_disconnected();
        v.state.daemon_connected = true;
        let (_cleared, new_alerts) = v
            .state
            .reconcile_sessions_with_alerts(snapshot_with_new_event);
        for alert in new_alerts {
            v.dispatch_attention_alert(alert);
        }
        cx.notify();
    });
    draw_frame(cx);

    view.read_with(cx, |v, _| {
        assert_eq!(
            v.recorded_attention_dispatches.borrow().len(),
            3,
            "genuinely new transition after reconnect must fire exactly 1 notification"
        );
        assert_eq!(
            v.state.attention.unread_reason(BETA_ID),
            Some(UnreadReason::NeedsReply)
        );
    });

    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

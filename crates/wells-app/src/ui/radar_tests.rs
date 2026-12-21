use std::collections::BTreeMap;

use gpui::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::AgentState;
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams};
use wells_test_harness::TestSandbox;

use super::radar_fixture::{BLOCKED, CHILL, CHILL_LEAD, DOCS, DONE, PAYMENTS, SOLO};
use super::radar_model::RadarSummary;
use super::{HIT_TARGETS, WellsAppView};
use crate::attention::UnreadReason;
use crate::keymap::{ActionRegistry, EffectiveKeymap, detect_keymap_conflicts};
use crate::layout_profiles::PANEL_RADAR;

const TEAMS: [&str; 3] = [CHILL, PAYMENTS, DOCS];

fn open<'a>(
    sandbox: &TestSandbox,
    cx: &'a mut TestAppContext,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let layout_path = Some(sandbox.root_dir().join("layout.json"));
    let dir = sandbox.root_dir().join("layouts");
    let (view, vcx) = cx.add_window_view(|window, cx| {
        let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
        view.enable_layout_profiles(Some(dir), cx);
        view.seed_radar_fixture(1_000);
        view.state.layout.inspector_open = true;
        view.state.layout.radar_open = true;
        view
    });
    resize(vcx, 1400.0, 900.0);
    (view, vcx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(width), px(height)));
    draw(cx);
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn require(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    draw(cx);
    bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let target = require(cx, selector);
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
}

fn run(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, id: &str, params: &[(&str, &str)]) {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: id.to_owned(),
        params,
    });
    view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx))
        .unwrap_or_else(|err| panic!("{id}: {err:?}"));
    draw(cx);
}

fn overlaps(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    a.left() < b.right() && b.left() < a.right() && a.top() < b.bottom() && b.top() < a.bottom()
}

fn assert_apart(cx: &mut VisualTestContext, a: &str, b: &str, width: f32) {
    let (first, second) = (require(cx, a), require(cx, b));
    assert!(
        !overlaps(first, second),
        "`{a}` {first:?} overlaps `{b}` {second:?} at width {width}"
    );
}

fn glowing(id: &str) -> bool {
    bounds(&format!("radar-glow-chip-{id}")).is_some()
}

#[gpui::test]
fn radar_counts_every_team_and_the_active_space_summary(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    for team in TEAMS {
        require(cx, &format!("radar-team-{team}"));
    }
    require(cx, "radar-team-standalone");
    let snapshot = view.read_with(cx, |v, _| v.radar_snapshot());
    assert_eq!(
        snapshot.summary,
        RadarSummary {
            teams: 3,
            running: 8,
            needs_you: 1,
            done: 1,
            errors: 0,
        }
    );
    let counts: Vec<(Option<&str>, usize, usize)> = snapshot
        .teams
        .iter()
        .map(|team| (team.id.as_deref(), team.live(), team.attention()))
        .collect();
    for want in [
        (Some(CHILL), 3, 1),
        (Some(PAYMENTS), 2, 1),
        (Some(DOCS), 2, 0),
        (None, 1, 0),
    ] {
        assert!(counts.contains(&want), "{want:?} missing from {counts:?}");
    }
    let ids: Vec<&str> = snapshot
        .needs_you
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(ids, [DONE, BLOCKED], "newest attention first");
}

#[gpui::test]
fn radar_highlights_blocked_and_done_agents_until_seen(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    require(cx, "radar-body");
    assert!(
        glowing(BLOCKED) && glowing(DONE),
        "blocked and done agents glow"
    );
    assert!(
        !glowing(CHILL_LEAD) && !glowing(SOLO),
        "quiet agents stay plain"
    );
    require(cx, &format!("radar-needs-{DONE}"));
    require(cx, &format!("sidebar-session-{DONE}-glow"));

    click(cx, &format!("radar-needs-{DONE}"));
    assert_eq!(
        view.read_with(cx, |v, _| v
            .state
            .layout
            .active_session_id()
            .map(str::to_owned)),
        Some(DONE.to_owned()),
        "clicking a Needs-you item focuses its pane"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.state.attention.unread_reason(DONE)),
        None
    );
    draw(cx);
    assert!(!glowing(DONE), "seen done agent stops glowing");
    assert!(bounds(&format!("radar-needs-{DONE}")).is_none());
    assert!(bounds(&format!("sidebar-session-{DONE}-glow")).is_none());
    assert!(
        glowing(BLOCKED),
        "a blocked agent keeps asking until it is answered"
    );

    view.update(cx, |v, _| {
        v.finish_radar_session("s-pay-api", AgentState::Done, 9_100)
    });
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.state.attention.unread_reason("s-pay-api")),
        Some(UnreadReason::BackgroundDone)
    );
    assert!(glowing("s-pay-api"), "a background finish lights up");
}

#[gpui::test]
fn clicking_a_blocked_needs_you_item_focuses_its_pane(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    click(cx, &format!("sidebar-team-name-{DOCS}"));
    assert!(view.read_with(cx, |v, _| !v.surface.is_terminal()));
    click(cx, "close-workspace-surface");
    click(cx, &format!("radar-needs-{BLOCKED}"));
    assert!(view.read_with(cx, |v, _| {
        v.surface.is_terminal() && v.state.layout.active_session_id() == Some(BLOCKED)
    }));
    click(cx, "radar-agent-s-chill-tests");
    assert_eq!(
        view.read_with(cx, |v, _| v
            .state
            .layout
            .active_session_id()
            .map(str::to_owned)),
        Some("s-chill-tests".to_owned())
    );
}

#[gpui::test]
fn radar_is_its_own_side_panel_toggled_apart_from_the_inspector(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    let radar_open = |view: &Entity<WellsAppView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| v.state.layout.radar_open)
    };
    let inspector = require(cx, "inspector-panel");
    let rail = require(cx, "radar-rail");
    assert!(
        rail.left() >= inspector.right(),
        "Radar sits in its own column, not inside the Inspector"
    );
    assert!(!overlaps(rail, inspector));

    run(&view, cx, "panel.radar", &[]);
    assert!(!radar_open(&view, cx) && bounds("radar-body").is_none());
    require(cx, "inspector-panel");
    cx.simulate_keystrokes("cmd-alt-r");
    draw(cx);
    assert!(radar_open(&view, cx));
    require(cx, "radar-body");
    click(cx, "radar-close-btn");
    assert!(!radar_open(&view, cx) && bounds("radar-rail").is_none());
    click(cx, "top-radar");
    require(cx, "radar-body");

    view.update(cx, |v, _| v.state.layout.inspector_open = false);
    draw(cx);
    require(cx, "radar-body");
    assert!(bounds("inspector-panel").is_none());
    run(&view, cx, "panel.radar", &[]);
    assert!(bounds("radar-rail").is_none());
    assert!(!view.read_with(cx, |v, _| v.state.layout.inspector_open));

    run(&view, cx, "layout.toggle_panel", &[("panel", PANEL_RADAR)]);
    require(cx, "radar-body");
    assert!(bounds("inspector-panel").is_none());
    run(&view, cx, "layout.toggle_panel", &[("panel", PANEL_RADAR)]);
    assert!(bounds("radar-rail").is_none());
}

#[gpui::test]
fn radar_stays_open_on_the_team_dashboard(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    click(cx, &format!("sidebar-team-name-{CHILL}"));
    assert!(view.read_with(cx, |v, _| !v.surface.is_terminal()));
    require(cx, "radar-body");
    view.update(cx, |v, _| v.state.layout.radar_open = false);
    draw(cx);
    assert!(bounds("radar-rail").is_none());
}

#[test]
fn toggle_radar_is_a_conflict_free_palette_action() {
    let keymap = EffectiveKeymap::defaults();
    let found = ActionRegistry::search(&keymap, "toggle radar");
    assert!(found.iter().any(|spec| spec.id == "panel.radar"));
    assert_eq!(
        keymap.badge_for_action(crate::keymap::ShortcutAction::ToggleRadar),
        Some("⌘⌥R".to_owned())
    );
    assert!(detect_keymap_conflicts(&keymap).is_empty());
}

fn assert_sidebar_layers(cx: &mut VisualTestContext, width: f32) {
    assert_apart(cx, "workspace-agents-open", "workspace-open-folder", width);
    assert_apart(cx, "workspace-skill", "workspace-history", width);
    for team in TEAMS {
        let name = format!("sidebar-team-name-{team}");
        assert_apart(cx, &format!("team-toggle-{team}"), &name, width);
        assert_apart(cx, &name, &format!("team-add-{team}"), width);
    }
    let toggle = require(cx, &format!("team-toggle-{CHILL}"));
    let rows: Vec<Bounds<Pixels>> = [CHILL_LEAD, BLOCKED, "s-chill-tests"]
        .iter()
        .map(|id| require(cx, &format!("sidebar-session-{id}")))
        .collect();
    for (index, row) in rows.iter().enumerate() {
        assert!(
            row.left() > toggle.right(),
            "agent rows are indented under the team at width {width}"
        );
        if let Some(next) = rows.get(index + 1) {
            assert!(row.bottom() <= next.top(), "rows overlap at width {width}");
        }
    }
    let header = require(cx, &format!("sidebar-team-name-{CHILL}"));
    assert!(header.bottom() <= rows[0].top());
}

#[gpui::test]
fn sidebar_shows_team_headers_over_indented_agent_rows_at_every_width(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (_view, cx) = open(&sandbox, cx);
    for (width, height) in [
        (1440.0, 900.0),
        (1280.0, 820.0),
        (960.0, 700.0),
        (720.0, 900.0),
    ] {
        resize(cx, width, height);
        assert_sidebar_layers(cx, width);
    }
}

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use gpui::{
    Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    TestAppContext, VisualContext, VisualTestContext, point, px, size,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::{
    DesktopCall, DesktopDiagnosticsResult, DesktopRunActionParams, DesktopRunActionResult,
    desktop_error_code,
};
use wells_test_harness::TestSandbox;

use super::{HIT_TARGETS, WellsAppView};
use crate::WorkspaceLayout;
use crate::keymap::ShortcutAction;

const SIDEBAR: &str = "workspace-titlebar";
const INSPECTOR: &str = "inspector-panel";
const QUICK_REPLY: &str = "quick-reply-input";

struct Fixture {
    sandbox: TestSandbox,
    layout_path: PathBuf,
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let layout_path = sandbox.root_dir().join("layout.json");
        let dir = sandbox.root_dir().join("layouts");
        Self {
            sandbox,
            layout_path,
            dir,
        }
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let paths = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let layout_path = Some(self.layout_path.clone());
        let dir = self.dir.clone();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.enable_layout_profiles(Some(dir), cx);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
        draw(vcx);
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn width(selector: &str) -> f32 {
    bounds(selector)
        .unwrap_or_else(|| panic!("`{selector}` is not rendered"))
        .size
        .width
        .as_f32()
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    action_id: &str,
    params: &[(&str, &str)],
) -> Result<DesktopRunActionResult, wells_protocol::JsonRpcError> {
    let params: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: action_id.to_owned(),
        params,
    });
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    draw(cx);
    reply.map(|value| serde_json::from_value(value).expect("run result"))
}

fn drag(cx: &mut VisualTestContext, selector: &str, to_x: f32) {
    let start = bounds(selector).expect("dock handle").center();
    let end = point(px(to_x), start.y);
    cx.simulate_event(MouseDownEvent {
        position: start,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    draw(cx);
    cx.simulate_event(MouseUpEvent {
        position: end,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    draw(cx);
}

fn saved_size(dir: &Path, file: &str, dock: &str) -> f64 {
    let raw = fs::read_to_string(dir.join(file)).expect("layout file");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("json");
    value["docks"][dock]["size"].as_f64().expect("size")
}

#[gpui::test]
fn switching_layouts_changes_rendered_docks_and_persists_choice(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    assert!(bounds(SIDEBAR).is_some() && bounds(QUICK_REPLY).is_some());
    assert!(bounds(INSPECTOR).is_none());

    let focus = run(&view, cx, "layout.switch", &[("name", "Focus")]).expect("focus");
    assert_eq!(focus.selection.layout.as_deref(), Some("Focus"));
    assert!(!focus.selection.sidebar_visible);
    assert!(bounds(SIDEBAR).is_none(), "Focus hides the left dock");
    assert!(bounds(QUICK_REPLY).is_some());

    let review = run(&view, cx, "layout.switch", &[("name", "review")]).expect("review");
    assert!(review.selection.inspector_open && review.selection.sidebar_visible);
    assert!(bounds(SIDEBAR).is_some());
    assert!(
        (width(INSPECTOR) - 440.0).abs() < 2.0,
        "{}",
        width(INSPECTOR)
    );
    assert!(review.status_banner.unwrap().contains("Review"));

    let saved = WorkspaceLayout::load_from_path(&fixture.layout_path).layout;
    assert_eq!(saved.layout_profile.as_deref(), Some("Review"));

    let err = run(&view, cx, "layout.switch", &[("name", "Nope")]).expect_err("missing");
    assert_eq!(err.code, desktop_error_code::ACTION_FAILED);
    assert!(
        err.message.contains("layout.switch: no layout named"),
        "{}",
        err.message
    );
}

#[gpui::test]
fn dragging_a_dock_edge_resizes_and_survives_restart(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    {
        let (view, cx) = fixture.open(cx);
        assert!((width(SIDEBAR) - 252.0).abs() < 2.0, "{}", width(SIDEBAR));
        drag(cx, "dock-resize-left", 350.0);
        assert!((width(SIDEBAR) - 350.0).abs() < 3.0, "{}", width(SIDEBAR));
        let name = view.read_with(cx, |v, _| v.layouts.profiles.active_name().to_owned());
        assert_eq!(name, "Default Copy");
        assert!((saved_size(&fixture.dir, "default-copy.json", "left") - 350.0).abs() < 1.0);

        view.update(cx, |v, _| v.toggle_inspector());
        draw(cx);
        drag(cx, "dock-resize-right", 1280.0 - 500.0);
        assert!(
            (width(INSPECTOR) - 500.0).abs() < 3.0,
            "{}",
            width(INSPECTOR)
        );
        assert!((saved_size(&fixture.dir, "default-copy.json", "right") - 500.0).abs() < 1.0);
    }
    let (_restarted, _restarted_cx) = fixture.open(cx);
    assert!((width(SIDEBAR) - 350.0).abs() < 3.0, "{}", width(SIDEBAR));
    assert!(
        (width(INSPECTOR) - 500.0).abs() < 3.0,
        "{}",
        width(INSPECTOR)
    );
}

#[gpui::test]
fn toggling_panels_and_hot_reload_keep_the_last_good_layout(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let hidden = run(
        &view,
        cx,
        "layout.toggle_panel",
        &[("panel", "quick_reply")],
    )
    .expect("hide");
    assert!(hidden.status_banner.unwrap().contains("Default Copy"));
    assert!(bounds(QUICK_REPLY).is_none());
    let file = fixture.dir.join("default-copy.json");

    fs::write(&file, "{ broken").expect("break file");
    view.update(cx, |v, _| v.reload_layout_profiles());
    draw(cx);
    assert!(bounds(QUICK_REPLY).is_none(), "keeps the last good layout");
    let diagnostics: DesktopDiagnosticsResult = serde_json::from_value(
        view.update_in(cx, |v, window, cx| {
            v.answer_desktop_call(&DesktopCall::Diagnostics, window, cx)
        })
        .expect("diagnostics"),
    )
    .expect("diagnostics json");
    assert!(
        diagnostics
            .current
            .iter()
            .any(|d| d.source == "layouts" && d.message.contains("default-copy.json")),
        "{:?}",
        diagnostics.current
    );
    let err = run(
        &view,
        cx,
        "layout.resize",
        &[("dock", "left"), ("size", "300")],
    )
    .expect_err("broken file is read-only");
    assert!(err.message.contains("fix the file"), "{}", err.message);
    assert_eq!(fs::read_to_string(&file).expect("read"), "{ broken");

    fs::write(&file, r#"{"name":"Default Copy","based_on":"Default"}"#).expect("fix");
    view.update(cx, |v, _| v.reload_layout_profiles());
    draw(cx);
    assert!(
        bounds(QUICK_REPLY).is_some(),
        "valid reload applies immediately"
    );
}

#[gpui::test]
fn palette_and_settings_drive_layouts_without_parameters(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    view.update_in(cx, |v, window, cx| {
        v.dispatch_shortcut_action(ShortcutAction::LayoutSwitch, true, window, cx)
    });
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.layouts.profiles.active_name().to_owned()),
        "Focus"
    );
    view.update_in(cx, |v, window, cx| {
        v.dispatch_shortcut_action(ShortcutAction::LayoutTogglePanel, true, window, cx)
    });
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.settings_open));
    let review = bounds("settings-layout-choice-2").expect("Review choice");
    cx.simulate_click(review.center(), Modifiers::none());
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.layouts.profiles.active_name().to_owned()),
        "Review"
    );
    let duplicate = bounds("settings-layout-duplicate").expect("duplicate button");
    cx.simulate_click(duplicate.center(), Modifiers::none());
    draw(cx);
    assert!(fixture.dir.join("review-copy.json").exists());
    assert!(bounds("settings-layout-delete").is_some());
}

#[gpui::test]
fn toggle_sidebar_explains_a_dock_without_the_teams_panel(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let removed =
        run(&view, cx, "layout.toggle_panel", &[("panel", "teams")]).expect("remove teams");
    assert!(!removed.selection.sidebar_visible);
    assert!(bounds(SIDEBAR).is_none());
    assert!(bounds("workspace-show-sidebar").is_none());
    view.update_in(cx, |v, window, cx| {
        v.dispatch_shortcut_action(ShortcutAction::ToggleSidebar, false, window, cx)
    });
    draw(cx);
    assert!(bounds(SIDEBAR).is_none());
    let banner = view
        .read_with(cx, |v, _| v.state.status_banner.clone())
        .unwrap_or_default();
    assert!(banner.contains("no Teams panel"), "{banner}");
}

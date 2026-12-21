use gpui::{Entity, Modifiers, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::SettingsSection;
use super::test_support::{click_in_settings, target_bounds};
use crate::keymap::ShortcutAction;
use crate::ui::WellsAppView;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn open<'a>(
    sandbox: &TestSandbox,
    cx: &'a mut TestAppContext,
    width: f32,
    height: f32,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let layout_path = Some(sandbox.root_dir().join("layout.json"));
    let (view, vcx) = cx.add_window_view(|window, cx| {
        WellsAppView::new_for_ui_test(paths, layout_path, window, cx)
    });
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(width), px(height)));
    draw(vcx);
    (view, vcx)
}

fn modal_size(cx: &mut VisualTestContext) -> (f32, f32) {
    draw(cx);
    let bounds = target_bounds("settings-modal").expect("settings-modal is rendered");
    (bounds.size.width.as_f32(), bounds.size.height.as_f32())
}

fn visit_every_section(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<(f32, f32)> {
    let mut sizes = Vec::new();
    for section in SettingsSection::ALL {
        let nav = format!("settings-nav-{}", section.id());
        let target = target_bounds(&nav).unwrap_or_else(|| panic!("{nav} is not rendered"));
        cx.simulate_click(target.center(), Modifiers::none());
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.settings_section), section);
        let page = format!("settings-page-{}", section.id());
        assert!(
            target_bounds(&page).is_some(),
            "{page} title is not rendered"
        );
        sizes.push(modal_size(cx));
    }
    sizes
}

fn assert_one_size(sizes: &[(f32, f32)], expected: (f32, f32)) {
    assert!(
        sizes.iter().all(|size| *size == sizes[0]),
        "every section must render the same modal size: {sizes:?}"
    );
    let (width, height) = sizes[0];
    assert!(
        (width - expected.0).abs() <= 2.0 && (height - expected.1).abs() <= 2.0,
        "modal is {width}x{height}, expected about {expected:?} inside its border"
    );
}

#[gpui::test]
fn settings_modal_keeps_one_size_on_every_section(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx, 1440.0, 900.0);
    view.update(cx, |v, _| v.open_settings());
    draw(cx);
    let sizes = visit_every_section(&view, cx);
    assert_one_size(&sizes, (880.0, 600.0));
    cx.simulate_window_resize(cx.window_handle(), size(px(720.0), px(520.0)));
    draw(cx);
    let narrow = visit_every_section(&view, cx);
    assert_one_size(&narrow, (672.0, 472.0));
    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn callers_open_settings_on_the_section_they_need(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx, 1280.0, 820.0);
    let cases = [
        (ShortcutAction::PanelFocus, SettingsSection::Layouts),
        (ShortcutAction::LayoutTogglePanel, SettingsSection::Layouts),
        (ShortcutAction::ExtensionInvoke, SettingsSection::Extensions),
    ];
    for (action, expected) in cases {
        view.update(cx, |v, _| {
            v.select_settings_section(SettingsSection::General);
            v.settings_open = false;
        });
        view.update_in(cx, |v, window, cx| {
            v.dispatch_shortcut_action(action, true, window, cx)
        });
        draw(cx);
        view.read_with(cx, |v, _| {
            assert!(v.settings_open, "{action:?} opens Settings");
            assert_eq!(v.settings_section, expected, "{action:?}");
        });
        let page = format!("settings-page-{}", expected.id());
        assert!(target_bounds(&page).is_some(), "{page} is shown");
    }
    view.update(cx, |v, cx| {
        v.select_settings_section(SettingsSection::General);
        v.open_herdr_import(cx);
    });
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.settings_section, SettingsSection::Import);
        assert!(v.herdr_import.open);
    });
    assert!(target_bounds("settings-herdr-open").is_some());
    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn general_switches_toggle_the_workspace_panels_and_radar(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx, 1280.0, 820.0);
    view.update(cx, |v, _| v.open_settings());
    draw(cx);
    let before = view.read_with(cx, |v, _| v.state.layout.radar_open);
    click_in_settings(&view, cx, "settings-radar");
    assert_eq!(
        view.read_with(cx, |v, _| v.state.layout.radar_open),
        !before
    );
    click_in_settings(&view, cx, "settings-nav-layouts");
    assert!(
        target_bounds("settings-layout-panel-radar").is_none(),
        "Radar is its own side panel, not a dock panel toggle"
    );
    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

#[gpui::test]
fn dev_tools_settings_show_only_errors_not_stale_status(cx: &mut TestAppContext) {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx, 1280.0, 820.0);
    view.update(cx, |v, _| {
        v.open_settings();
        v.panels.devtools.notice = Some("Docker is on (read-only).".to_owned());
    });
    click_in_settings(&view, cx, "settings-nav-devtools");
    assert!(target_bounds("settings-devtools-error").is_none());
    view.update(cx, |v, _| {
        v.panels.devtools.settings_error = Some("cannot save devtools.json".to_owned());
    });
    draw(cx);
    assert!(target_bounds("settings-devtools-error").is_some());
    click_in_settings(&view, cx, "settings-devtools-open");
    assert!(view.read_with(cx, |v, _| v.panels.devtools.open && !v.settings_open));
    drop(view);
    sandbox.assert_no_leaks().expect("zero leaks");
}

use std::collections::{BTreeMap, BTreeSet};

use gpui::{Entity, Modifiers, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::quota::{QuotaProvider, QuotaSnapshot, QuotaSource, QuotaWindow, WindowKind};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::WellsAppView;
use super::quota_ui::{UsageTone, settings_path, usage_rows};
use super::settings::SettingsSection;
use super::settings::test_support::{click_in_settings, target_bounds};

pub(super) const NOW: i64 = 1_766_400_000;

pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

pub(super) fn open<'a>(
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
    let (view, vcx) = cx.add_window_view(|window, cx| {
        WellsAppView::new_for_ui_test(paths, layout_path, window, cx)
    });
    let handle = vcx.window_handle();
    vcx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
    draw(vcx);
    (view, vcx)
}

pub(super) fn window(kind: WindowKind, used: f64, resets_at: Option<i64>) -> QuotaWindow {
    QuotaWindow {
        kind,
        used_percent: used,
        resets_at,
    }
}

pub(super) fn snapshot(
    provider: QuotaProvider,
    windows: Vec<QuotaWindow>,
    age: i64,
) -> QuotaSnapshot {
    QuotaSnapshot {
        provider,
        windows,
        observed_at: NOW - age,
        source: QuotaSource::Local,
        plan: Some("plus".to_owned()),
    }
}

pub(super) fn fixture() -> (
    BTreeMap<QuotaProvider, QuotaSnapshot>,
    BTreeSet<QuotaProvider>,
) {
    let snapshots = BTreeMap::from([
        (
            QuotaProvider::Codex,
            snapshot(
                QuotaProvider::Codex,
                vec![
                    window(WindowKind::FiveHour, 20.0, Some(NOW + 3600)),
                    window(WindowKind::Weekly, 85.0, Some(NOW + 3 * 86_400)),
                ],
                120,
            ),
        ),
        (
            QuotaProvider::Claude,
            snapshot(
                QuotaProvider::Claude,
                vec![window(WindowKind::FiveHour, 100.0, Some(NOW + 600))],
                60,
            ),
        ),
        (
            QuotaProvider::Grok,
            snapshot(
                QuotaProvider::Grok,
                vec![window(WindowKind::Weekly, 10.0, Some(NOW + 86_400))],
                7200,
            ),
        ),
        (
            QuotaProvider::Antigravity,
            snapshot(
                QuotaProvider::Antigravity,
                vec![window(WindowKind::FiveHour, 100.0, Some(NOW - 5))],
                300,
            ),
        ),
    ]);
    let installed = BTreeSet::from([QuotaProvider::Gemini, QuotaProvider::Codex]);
    (snapshots, installed)
}

pub(super) fn seed(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, sandbox: &TestSandbox) {
    let (snapshots, installed) = fixture();
    let path = settings_path(&sandbox.root_dir().join("config"));
    view.update(cx, |v, cx| {
        v.quota.load(Some(path));
        v.quota.now_override = Some(NOW);
        v.quota.snapshots = snapshots;
        v.quota.installed = installed;
        cx.notify();
    });
    draw(cx);
}

pub(super) fn shown(selector: &str) -> bool {
    target_bounds(selector).is_some()
}

#[test]
fn rows_cover_only_providers_with_data() {
    let (snapshots, _) = fixture();
    let rows = usage_rows(&snapshots, &BTreeMap::new(), &BTreeSet::new(), NOW);
    let order: Vec<_> = rows.iter().map(|r| r.provider).collect();
    assert_eq!(
        order,
        [
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity,
            QuotaProvider::Grok
        ]
    );
    let tones: Vec<_> = rows.iter().map(|r| r.tone()).collect();
    assert_eq!(
        tones,
        [
            UsageTone::Exhausted,
            UsageTone::Low,
            UsageTone::Normal,
            UsageTone::Muted
        ]
    );
    assert_eq!(rows[1].windows[0].countdown.as_deref(), Some("1h"));
    assert_eq!(rows[2].windows[0].countdown.as_deref(), Some("reset"));
    assert_eq!(rows[3].age.as_deref(), Some("2h ago"));
    assert!(usage_rows(&BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), NOW).is_empty());
}

#[gpui::test]
fn the_usage_block_shows_each_state_with_its_tone(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    assert!(!shown("sidebar-usage"));
    seed(&view, cx, &sandbox);
    assert!(shown("sidebar-usage"));
    for selector in [
        "sidebar-usage-codex-5h-normal",
        "sidebar-usage-codex-7d-low",
        "sidebar-usage-codex-low",
        "sidebar-usage-claude-5h-out",
        "sidebar-usage-claude-out",
        "sidebar-usage-grok-7d-muted",
        "sidebar-usage-grok-muted",
        "sidebar-usage-grok-5h-none",
        "sidebar-usage-antigravity-5h-normal",
        "sidebar-usage-antigravity-7d-none",
        "sidebar-usage-columns",
    ] {
        assert!(shown(selector), "{selector} is not rendered");
    }
    assert!(!shown("sidebar-usage-gemini-muted"));
    assert!(!shown("sidebar-usage-cursor-muted"));
    let usage = target_bounds("sidebar-usage").expect("usage");
    let footer = target_bounds("workspace-skill").expect("footer");
    assert!(usage.bottom() <= footer.top() + px(1.0));
}

#[gpui::test]
fn collapsing_the_block_hides_rows_and_is_remembered(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    seed(&view, cx, &sandbox);
    let toggle = target_bounds("sidebar-usage-toggle").expect("toggle");
    cx.simulate_click(toggle.center(), Modifiers::none());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.quota.settings.collapsed));
    assert!(shown("sidebar-usage-collapsed"));
    assert!(!shown("sidebar-usage-codex-5h-normal"));
    assert!(!shown("sidebar-usage-codex-low"));
    let path = settings_path(&sandbox.root_dir().join("config"));
    let saved = std::fs::read_to_string(&path).expect("saved settings");
    assert!(saved.contains("\"collapsed\": true"));
    view.update(cx, |v, _| {
        v.quota.settings.collapsed = false;
        v.quota.load(Some(path.clone()));
    });
    assert!(view.read_with(cx, |v, _| v.quota.settings.collapsed));
    let toggle = target_bounds("sidebar-usage-toggle").expect("toggle");
    cx.simulate_click(toggle.center(), Modifiers::none());
    draw(cx);
    assert!(shown("sidebar-usage-codex-5h-normal"));
}

#[gpui::test]
fn clicking_a_row_shows_its_source_and_plan(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    seed(&view, cx, &sandbox);
    assert!(!shown("sidebar-usage-codex-details"));
    let row = target_bounds("sidebar-usage-codex-low").expect("codex row");
    cx.simulate_click(row.center(), Modifiers::none());
    draw(cx);
    assert!(shown("sidebar-usage-codex-details"));
    assert_eq!(
        view.read_with(cx, |v, _| v.quota.expanded),
        Some(QuotaProvider::Codex)
    );
}

#[test]
fn a_broken_settings_file_falls_back_to_defaults_with_a_notice() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let path = sandbox.root_dir().join("quota.json");
    std::fs::write(&path, "{ nope").expect("write");
    let mut ui = super::quota_ui::QuotaUi::default();
    ui.load(Some(path));
    assert!(!ui.settings.collapsed);
    assert!(ui.notice.is_some());
}

#[gpui::test]
fn usage_settings_switches_start_off_and_are_saved(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    seed(&view, cx, &sandbox);
    view.update(cx, |v, _| v.open_settings_section(SettingsSection::Usage));
    draw(cx);
    assert!(view.read_with(cx, |v, _| !v.quota.settings.fetch.any()));
    for selector in [
        "settings-page-usage",
        "settings-usage-privacy",
        "settings-usage-local-codex",
        "settings-usage-local-cursor",
        "settings-usage-fetch-claude",
        "settings-usage-fetch-cursor",
    ] {
        super::settings::test_support::reveal_in_settings(&view, cx, selector);
        assert!(shown(selector), "{selector} is not rendered");
    }
    assert!(!shown("settings-usage-fetch-grok"));
    click_in_settings(&view, cx, "settings-usage-fetch-claude");
    assert!(view.read_with(cx, |v, _| {
        v.quota.settings.fetch.is_enabled(QuotaProvider::Claude)
    }));
    let path = settings_path(&sandbox.root_dir().join("config"));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("saved")).expect("json");
    assert_eq!(saved["fetch"]["enabled"], serde_json::json!(["claude"]));
    view.update(cx, |v, _| {
        v.quota
            .fetch_errors
            .insert(QuotaProvider::Claude, "Re-login in the CLI".to_owned());
    });
    let rows = view.read_with(cx, |v, _| v.quota.rows());
    let claude = rows
        .iter()
        .find(|r| r.provider == QuotaProvider::Claude)
        .expect("claude");
    assert_eq!(claude.note.as_deref(), Some("Re-login in the CLI"));
    click_in_settings(&view, cx, "settings-usage-fetch-claude");
    assert!(view.read_with(cx, |v, _| !v.quota.settings.fetch.any()
        && v.quota.fetch_errors.is_empty()));
}

#[test]
fn newer_official_numbers_replace_older_local_ones() {
    let mut ui = super::quota_ui::QuotaUi::default();
    let (snapshots, _) = fixture();
    ui.snapshots = snapshots;
    let mut api = ui.snapshots[&QuotaProvider::Codex].clone();
    api.source = QuotaSource::Api;
    api.observed_at = NOW;
    ui.api_snapshots.insert(QuotaProvider::Codex, api.clone());
    let mut old = api;
    old.observed_at = NOW - 99_999;
    ui.api_snapshots.insert(QuotaProvider::Claude, old);
    let merged = ui.merged();
    assert_eq!(merged[&QuotaProvider::Codex].source, QuotaSource::Api);
    assert_eq!(merged[&QuotaProvider::Claude].source, QuotaSource::Local);
}

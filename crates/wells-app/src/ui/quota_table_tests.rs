use std::collections::{BTreeMap, BTreeSet};

use gpui::TestAppContext;
use wells_core::quota::{QuotaProvider, WindowKind};
use wells_test_harness::TestSandbox;

use super::quota_tests::{NOW, draw, fixture, open, seed, shown, snapshot, window};
use super::quota_ui::{QuotaSettings, UsageRow, settings_path, usage_rows};
use super::quota_view::cell_text;
use super::settings::SettingsSection;
use super::settings::test_support::click_in_settings;

fn providers(rows: &[UsageRow]) -> Vec<QuotaProvider> {
    rows.iter().map(|r| r.provider).collect()
}

#[test]
fn a_provider_is_listed_only_when_it_has_numbers_or_an_error_and_is_not_hidden() {
    let provider = QuotaProvider::Codex;
    let (all, _) = fixture();
    let with_data = BTreeMap::from([(provider, all[&provider].clone())]);
    let error = BTreeMap::from([(provider, "Network: curl: (28) timed out".to_owned())]);
    let hidden = BTreeSet::from([provider]);
    let cases = [
        (&with_data, &BTreeMap::new(), &BTreeSet::new(), true),
        (&with_data, &BTreeMap::new(), &hidden, false),
        (&BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), false),
        (&BTreeMap::new(), &error, &BTreeSet::new(), true),
        (&BTreeMap::new(), &error, &hidden, false),
        (&with_data, &error, &BTreeSet::new(), true),
        (&with_data, &error, &hidden, false),
    ];
    for (index, (snapshots, notes, hidden, listed)) in cases.into_iter().enumerate() {
        let rows = usage_rows(snapshots, notes, hidden, NOW);
        assert_eq!(rows.len() == 1, listed, "case {index}");
        assert_eq!(
            rows.first().and_then(|r| r.note.as_deref()),
            if listed {
                notes.get(&provider).map(String::as_str)
            } else {
                None
            },
            "case {index}"
        );
    }
}

#[test]
fn hiding_every_provider_leaves_no_rows() {
    let (snapshots, _) = fixture();
    let hidden: BTreeSet<_> = QuotaProvider::ALL.into_iter().collect();
    assert!(usage_rows(&snapshots, &BTreeMap::new(), &hidden, NOW).is_empty());
    let some = BTreeSet::from([QuotaProvider::Claude, QuotaProvider::Grok]);
    assert_eq!(
        providers(&usage_rows(&snapshots, &BTreeMap::new(), &some, NOW)),
        [QuotaProvider::Codex, QuotaProvider::Antigravity]
    );
}

#[test]
fn a_missing_window_shows_a_dash_and_percents_are_what_is_left() {
    let (snapshots, _) = fixture();
    let rows = usage_rows(&snapshots, &BTreeMap::new(), &BTreeSet::new(), NOW);
    let grok = rows.iter().find(|r| r.provider == QuotaProvider::Grok);
    let grok = grok.expect("grok");
    assert_eq!(cell_text(grok.short_window()), "–");
    assert_eq!(cell_text(grok.long_window()), "90%");
    let codex = &rows[1];
    assert_eq!(cell_text(codex.short_window()), "80%");
    assert_eq!(cell_text(codex.long_window()), "15%");
    assert_eq!(cell_text(None), "–");
}

#[test]
fn windows_fill_the_closest_column() {
    let cases = [
        (vec![WindowKind::Daily], Some("Day"), None),
        (vec![WindowKind::BillingPeriod], None, Some("Period")),
        (vec![WindowKind::Minutes(60)], Some("1h"), None),
        (
            vec![WindowKind::Daily, WindowKind::FiveHour, WindowKind::Weekly],
            Some("5h"),
            Some("7d"),
        ),
        (
            vec![WindowKind::BillingPeriod, WindowKind::Weekly],
            None,
            Some("7d"),
        ),
    ];
    for (kinds, short, long) in cases {
        let windows = kinds.iter().map(|k| window(*k, 10.0, None)).collect();
        let snapshots = BTreeMap::from([(
            QuotaProvider::Gemini,
            snapshot(QuotaProvider::Gemini, windows, 10),
        )]);
        let rows = usage_rows(&snapshots, &BTreeMap::new(), &BTreeSet::new(), NOW);
        let label = |w: Option<&super::quota_ui::UsageWindowRow>| w.map(|w| w.label.clone());
        assert_eq!(label(rows[0].short_window()).as_deref(), short, "{kinds:?}");
        assert_eq!(label(rows[0].long_window()).as_deref(), long, "{kinds:?}");
    }
}

#[test]
fn old_settings_files_load_with_every_provider_shown() {
    let old: QuotaSettings =
        serde_json::from_str(r#"{"collapsed":true,"fetch":{"enabled":["claude"]}}"#)
            .expect("old settings");
    assert!(old.collapsed);
    assert!(
        QuotaProvider::ALL
            .into_iter()
            .all(|p| old.shows_in_sidebar(p))
    );
    let fresh = serde_json::to_value(QuotaSettings::default()).expect("json");
    assert!(fresh.get("sidebar_hidden").is_none());
}

#[test]
fn the_sidebar_switches_survive_a_save_and_load() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let path = sandbox.root_dir().join("quota.json");
    let mut ui = super::quota_ui::QuotaUi::default();
    ui.load(Some(path.clone()));
    ui.settings.set_sidebar(QuotaProvider::Grok, false);
    ui.settings.set_sidebar(QuotaProvider::Codex, false);
    ui.settings.set_sidebar(QuotaProvider::Codex, true);
    ui.save();
    let mut reloaded = super::quota_ui::QuotaUi::default();
    reloaded.load(Some(path));
    assert_eq!(reloaded.notice, None);
    assert_eq!(
        reloaded.settings.sidebar_hidden,
        BTreeSet::from([QuotaProvider::Grok])
    );
}

#[gpui::test]
fn turning_off_a_provider_in_settings_removes_its_row(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    seed(&view, cx, &sandbox);
    assert!(shown("sidebar-usage-codex-low"));
    view.update(cx, |v, _| v.open_settings_section(SettingsSection::Usage));
    draw(cx);
    click_in_settings(&view, cx, "settings-usage-sidebar-codex");
    assert!(view.read_with(cx, |v, _| {
        !v.quota.settings.shows_in_sidebar(QuotaProvider::Codex)
    }));
    let path = settings_path(&sandbox.root_dir().join("config"));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("saved")).expect("json");
    assert_eq!(saved["sidebar_hidden"], serde_json::json!(["codex"]));
    view.update(cx, |v, _| v.settings_open = false);
    draw(cx);
    assert!(!shown("sidebar-usage-codex-low"));
    assert!(shown("sidebar-usage-claude-out"));
    view.update(cx, |v, _| {
        for provider in QuotaProvider::ALL {
            v.set_usage_sidebar(provider, false);
        }
    });
    draw(cx);
    assert!(!shown("sidebar-usage"));
    assert!(!shown("sidebar-usage-collapsed"));
}

#[gpui::test]
fn an_error_is_a_marker_on_the_row_and_a_line_in_its_details(cx: &mut TestAppContext) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let (view, cx) = open(&sandbox, cx);
    seed(&view, cx, &sandbox);
    view.update(cx, |v, cx| {
        v.quota.settings.fetch.set(QuotaProvider::Cursor, true);
        v.quota.fetch_errors.insert(
            QuotaProvider::Cursor,
            "Network: curl: (28) Connection timed out".to_owned(),
        );
        v.toggle_usage_details(QuotaProvider::Cursor);
        cx.notify();
    });
    draw(cx);
    for selector in [
        "sidebar-usage-cursor-warning",
        "sidebar-usage-cursor-5h-none",
        "sidebar-usage-cursor-7d-none",
        "sidebar-usage-cursor-details",
    ] {
        assert!(shown(selector), "{selector} is not rendered");
    }
    assert!(!shown("sidebar-usage-codex-warning"));
}

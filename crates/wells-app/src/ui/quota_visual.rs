use std::collections::{BTreeMap, BTreeSet};

use gpui::Context;
use std::path::Path;

use wells_core::quota::{
    LocalSources, QuotaProvider, QuotaSnapshot, QuotaSource, QuotaWindow, WindowKind,
};

use super::WellsAppView;

fn window(kind: WindowKind, used: f64, resets_at: i64) -> QuotaWindow {
    QuotaWindow {
        kind,
        used_percent: used,
        resets_at: Some(resets_at),
    }
}

fn snapshot(
    provider: QuotaProvider,
    windows: Vec<QuotaWindow>,
    observed_at: i64,
    plan: Option<&str>,
) -> QuotaSnapshot {
    QuotaSnapshot {
        provider,
        windows,
        observed_at,
        source: QuotaSource::Local,
        plan: plan.map(str::to_owned),
    }
}

fn fixture(now: i64) -> BTreeMap<QuotaProvider, QuotaSnapshot> {
    let entries = [
        snapshot(
            QuotaProvider::Claude,
            vec![
                window(WindowKind::FiveHour, 21.0, now + 3 * 3600 + 12 * 60),
                window(WindowKind::Weekly, 48.0, now + 4 * 86_400),
            ],
            now - 40,
            None,
        ),
        snapshot(
            QuotaProvider::Codex,
            vec![
                window(WindowKind::FiveHour, 86.0, now + 44 * 60),
                window(WindowKind::Weekly, 64.0, now + 2 * 86_400 + 5 * 3600),
            ],
            now - 240,
            Some("plus"),
        ),
        snapshot(
            QuotaProvider::Antigravity,
            vec![window(
                WindowKind::FiveHour,
                100.0,
                now + 3 * 3600 + 44 * 60,
            )],
            now - 900,
            None,
        ),
        snapshot(
            QuotaProvider::Grok,
            vec![window(WindowKind::Weekly, 12.0, now + 5 * 86_400)],
            now - 3 * 3600,
            Some("SuperGrok"),
        ),
    ];
    entries.into_iter().map(|s| (s.provider, s)).collect()
}

impl WellsAppView {
    fn seed_quota_fetch(&mut self, now: i64) {
        let home = std::env::var_os("HOME").unwrap_or_default();
        self.quota.env = Some(super::quota_ui::QuotaEnv {
            sources: LocalSources::new(Path::new(&home), None, Path::new("/tmp/wells-state")),
            search_path: None,
        });
        let mut gemini = snapshot(
            QuotaProvider::Gemini,
            vec![window(WindowKind::Daily, 35.0, now + 9 * 3600)],
            now - 180,
            Some("gemini-2.5-pro"),
        );
        gemini.source = QuotaSource::Api;
        self.quota.api_snapshots = BTreeMap::from([(QuotaProvider::Gemini, gemini)]);
        self.quota.settings.fetch.set(QuotaProvider::Gemini, true);
        self.quota.settings.fetch.set(QuotaProvider::Cursor, true);
        self.quota.fetch_checked = BTreeMap::from([
            (QuotaProvider::Gemini, now - 180),
            (QuotaProvider::Cursor, now - 180),
        ]);
        self.quota.fetch_errors =
            BTreeMap::from([(QuotaProvider::Cursor, "Re-login in the CLI".to_owned())]);
    }

    pub fn quota_visual_seed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let now = self.quota.now();
        self.quota.snapshots = fixture(now);
        self.quota.installed = BTreeSet::from([QuotaProvider::Gemini, QuotaProvider::Cursor]);
        self.seed_quota_fetch(now);
        self.quota.settings.collapsed = collapsed;
        self.quota.expanded = None;
        self.state.layout.sidebar_visible = true;
        self.state.status_banner = None;
        self.settings_open = false;
        cx.notify();
    }
}

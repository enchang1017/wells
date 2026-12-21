use std::collections::{BTreeMap, BTreeSet};

use gpui::Context;
use wells_core::quota::{QuotaProvider, QuotaSnapshot, QuotaSource, QuotaWindow, WindowKind};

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
    pub fn quota_visual_seed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let now = self.quota.now();
        self.quota.snapshots = fixture(now);
        self.quota.installed = BTreeSet::from([QuotaProvider::Gemini, QuotaProvider::Cursor]);
        self.quota.settings.collapsed = collapsed;
        self.quota.expanded = None;
        self.state.layout.sidebar_visible = true;
        self.state.status_banner = None;
        self.settings_open = false;
        cx.notify();
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::Task;
use serde::{Deserialize, Serialize};
use wells_core::quota::fetch::FetchSettings;
use wells_core::quota::{
    LocalSources, QuotaLevel, QuotaProvider, QuotaSnapshot, QuotaSource, WindowKind, format_age,
    format_countdown, resolve,
};

use super::WellsAppView;
use crate::theme::ThemePalette;

pub(super) const QUOTA_POLL: Duration = Duration::from_secs(60);
const SETTINGS_FILE: &str = "quota.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct QuotaSettings {
    #[serde(default)]
    pub(super) collapsed: bool,
    #[serde(default)]
    pub(super) fetch: FetchSettings,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) sidebar_hidden: BTreeSet<QuotaProvider>,
}

impl QuotaSettings {
    pub(super) fn shows_in_sidebar(&self, provider: QuotaProvider) -> bool {
        !self.sidebar_hidden.contains(&provider)
    }

    pub(super) fn set_sidebar(&mut self, provider: QuotaProvider, on: bool) {
        if on {
            self.sidebar_hidden.remove(&provider);
        } else {
            self.sidebar_hidden.insert(provider);
        }
    }
}

pub(super) fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SETTINGS_FILE)
}

fn load_settings(path: Option<&Path>) -> (QuotaSettings, Option<String>) {
    let Some(path) = path else {
        return (QuotaSettings::default(), None);
    };
    match wells_core::read_json::<QuotaSettings>(path) {
        Ok(found) => (found.unwrap_or_default(), None),
        Err(err) => (
            QuotaSettings::default(),
            Some(format!("Usage settings were reset: {err}")),
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UsageTone {
    Normal,
    Low,
    Exhausted,
    Muted,
}

impl UsageTone {
    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Low => "low",
            Self::Exhausted => "out",
            Self::Muted => "muted",
        }
    }

    pub(super) const fn color(self, p: ThemePalette) -> u32 {
        match self {
            Self::Normal => p.accent_emerald,
            Self::Low => p.accent_amber,
            Self::Exhausted => p.accent_red,
            Self::Muted => p.text_muted,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct UsageWindowRow {
    pub(super) kind: WindowKind,
    pub(super) label: String,
    pub(super) remaining: f64,
    pub(super) tone: UsageTone,
    pub(super) countdown: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct UsageRow {
    pub(super) provider: QuotaProvider,
    pub(super) windows: Vec<UsageWindowRow>,
    pub(super) age: Option<String>,
    pub(super) stale: bool,
    pub(super) source: Option<QuotaSource>,
    pub(super) plan: Option<String>,
    pub(super) note: Option<String>,
}

impl UsageRow {
    pub(super) fn tone(&self) -> UsageTone {
        if self.windows.is_empty() || self.stale {
            return UsageTone::Muted;
        }
        let worst = |tone: UsageTone| self.windows.iter().any(|w| w.tone == tone);
        if worst(UsageTone::Exhausted) {
            UsageTone::Exhausted
        } else if worst(UsageTone::Low) {
            UsageTone::Low
        } else {
            UsageTone::Normal
        }
    }

    fn first_window(&self, kinds: &[WindowKind]) -> Option<&UsageWindowRow> {
        kinds
            .iter()
            .find_map(|kind| self.windows.iter().find(|w| w.kind == *kind))
    }

    pub(super) fn short_window(&self) -> Option<&UsageWindowRow> {
        self.first_window(&[WindowKind::FiveHour, WindowKind::Daily])
            .or_else(|| {
                self.windows
                    .iter()
                    .find(|w| matches!(w.kind, WindowKind::Minutes(_)))
            })
    }

    pub(super) fn long_window(&self) -> Option<&UsageWindowRow> {
        self.first_window(&[WindowKind::Weekly, WindowKind::BillingPeriod])
    }

    pub(super) fn lowest_remaining(&self) -> Option<f64> {
        self.windows
            .iter()
            .map(|w| w.remaining)
            .min_by(f64::total_cmp)
    }
}

fn tone_for(level: QuotaLevel, stale: bool) -> UsageTone {
    match level {
        _ if stale => UsageTone::Muted,
        QuotaLevel::Normal | QuotaLevel::Reset => UsageTone::Normal,
        QuotaLevel::Low => UsageTone::Low,
        QuotaLevel::Exhausted => UsageTone::Exhausted,
    }
}

fn row_for(provider: QuotaProvider, snapshot: Option<&QuotaSnapshot>, now: i64) -> UsageRow {
    let Some(snapshot) = snapshot else {
        return UsageRow {
            provider,
            windows: Vec::new(),
            age: None,
            stale: false,
            source: None,
            plan: None,
            note: None,
        };
    };
    let resolved = resolve(snapshot, now);
    let windows = resolved
        .windows
        .iter()
        .map(|w| UsageWindowRow {
            kind: w.kind,
            label: w.kind.label(),
            remaining: w.remaining_percent,
            tone: tone_for(w.level, resolved.stale),
            countdown: if w.level == QuotaLevel::Reset {
                Some("reset".to_owned())
            } else {
                w.resets_in_secs.map(format_countdown)
            },
        })
        .collect();
    UsageRow {
        provider,
        windows,
        age: Some(format_age(resolved.age_secs)),
        stale: resolved.stale,
        source: Some(resolved.source),
        plan: resolved.plan,
        note: None,
    }
}

pub(super) fn usage_rows(
    snapshots: &BTreeMap<QuotaProvider, QuotaSnapshot>,
    notes: &BTreeMap<QuotaProvider, String>,
    hidden: &BTreeSet<QuotaProvider>,
    now: i64,
) -> Vec<UsageRow> {
    QuotaProvider::ALL
        .into_iter()
        .filter(|p| !hidden.contains(p))
        .filter(|p| snapshots.contains_key(p) || notes.contains_key(p))
        .map(|p| UsageRow {
            note: notes.get(&p).cloned(),
            ..row_for(p, snapshots.get(&p), now)
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(super) struct QuotaEnv {
    pub(super) sources: LocalSources,
    pub(super) search_path: Option<OsString>,
}

#[derive(Default)]
pub(super) struct QuotaUi {
    pub(super) env: Option<QuotaEnv>,
    pub(super) snapshots: BTreeMap<QuotaProvider, QuotaSnapshot>,
    pub(super) installed: BTreeSet<QuotaProvider>,
    pub(super) settings: QuotaSettings,
    pub(super) settings_path: Option<PathBuf>,
    pub(super) notice: Option<String>,
    pub(super) expanded: Option<QuotaProvider>,
    pub(super) now_override: Option<i64>,
    pub(super) api_snapshots: BTreeMap<QuotaProvider, QuotaSnapshot>,
    pub(super) fetch_errors: BTreeMap<QuotaProvider, String>,
    pub(super) fetch_checked: BTreeMap<QuotaProvider, i64>,
    pub(super) task: Option<Task<()>>,
}

impl QuotaUi {
    pub(super) fn now(&self) -> i64 {
        self.now_override
            .unwrap_or_else(|| i64::try_from(wells_core::now_epoch_ms() / 1000).unwrap_or(0))
    }

    pub(super) fn merged(&self) -> BTreeMap<QuotaProvider, QuotaSnapshot> {
        let mut merged = self.snapshots.clone();
        for (provider, api) in &self.api_snapshots {
            let newer = merged
                .get(provider)
                .is_none_or(|local| api.observed_at > local.observed_at);
            if newer {
                merged.insert(*provider, api.clone());
            }
        }
        merged
    }

    pub(super) fn rows(&self) -> Vec<UsageRow> {
        let notes = self
            .fetch_errors
            .iter()
            .filter(|(provider, _)| self.settings.fetch.is_enabled(**provider))
            .map(|(provider, error)| (*provider, error.clone()))
            .collect();
        usage_rows(
            &self.merged(),
            &notes,
            &self.settings.sidebar_hidden,
            self.now(),
        )
    }

    pub(super) fn load(&mut self, settings_path: Option<PathBuf>) {
        let (settings, notice) = load_settings(settings_path.as_deref());
        self.settings = settings;
        self.notice = notice;
        self.settings_path = settings_path;
    }

    pub(super) fn save(&mut self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(err) = wells_core::write_json_atomic(path, &self.settings) {
            self.notice = Some(format!("Could not save usage settings: {err}"));
        }
    }
}

impl WellsAppView {
    pub(super) fn toggle_usage_collapsed(&mut self) {
        self.quota.settings.collapsed = !self.quota.settings.collapsed;
        self.quota.save();
    }

    pub(super) fn set_usage_sidebar(&mut self, provider: QuotaProvider, on: bool) {
        self.quota.settings.set_sidebar(provider, on);
        if !on && self.quota.expanded == Some(provider) {
            self.quota.expanded = None;
        }
        self.quota.save();
    }

    pub(super) fn toggle_usage_details(&mut self, provider: QuotaProvider) {
        self.quota.expanded = if self.quota.expanded == Some(provider) {
            None
        } else {
            Some(provider)
        };
    }
}

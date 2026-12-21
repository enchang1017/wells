use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Context, Task};
use serde::{Deserialize, Serialize};
use wells_core::quota::{
    LocalReader, LocalSources, QuotaLevel, QuotaProvider, QuotaSnapshot, QuotaSource, format_age,
    format_countdown, installed_providers, resolve,
};

use super::WellsAppView;
use crate::theme::ThemePalette;

pub(super) const QUOTA_POLL: Duration = Duration::from_secs(60);
const SETTINGS_FILE: &str = "quota.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct QuotaSettings {
    #[serde(default)]
    pub(super) collapsed: bool,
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
    installed: &BTreeSet<QuotaProvider>,
    now: i64,
) -> Vec<UsageRow> {
    QuotaProvider::ALL
        .into_iter()
        .filter(|p| installed.contains(p) || snapshots.contains_key(p))
        .map(|p| row_for(p, snapshots.get(&p), now))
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
    task: Option<Task<()>>,
}

impl QuotaUi {
    pub(super) fn now(&self) -> i64 {
        self.now_override
            .unwrap_or_else(|| i64::try_from(wells_core::now_epoch_ms() / 1000).unwrap_or(0))
    }

    pub(super) fn rows(&self) -> Vec<UsageRow> {
        usage_rows(&self.snapshots, &self.installed, self.now())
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

struct PollResult {
    reader: LocalReader,
    snapshots: BTreeMap<QuotaProvider, QuotaSnapshot>,
    installed: BTreeSet<QuotaProvider>,
}

fn poll_once(mut reader: LocalReader, search_path: Option<OsString>, now: i64) -> PollResult {
    let snapshots = reader.read_all(now);
    let installed = installed_providers(reader.sources(), search_path.as_deref());
    PollResult {
        reader,
        snapshots,
        installed,
    }
}

impl WellsAppView {
    pub(super) fn enable_quota(
        &mut self,
        env: QuotaEnv,
        settings_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.quota.load(settings_path);
        self.quota.env = Some(env.clone());
        let mut reader = Some(LocalReader::new(env.sources));
        let task = cx.spawn(async move |this, cx| {
            while let Some(current) = reader.take() {
                let Ok(path) = this.update(cx, |view, _| view.quota_search_path()) else {
                    break;
                };
                let now = i64::try_from(wells_core::now_epoch_ms() / 1000).unwrap_or(0);
                let result = cx
                    .background_executor()
                    .spawn(async move { poll_once(current, path, now) })
                    .await;
                reader = Some(result.reader);
                let applied = this.update(cx, |view, cx| {
                    view.quota.snapshots = result.snapshots;
                    view.quota.installed = result.installed;
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
                cx.background_executor().timer(QUOTA_POLL).await;
            }
        });
        self.quota.task = Some(task);
    }

    fn quota_search_path(&self) -> Option<OsString> {
        let fixed = self.quota.env.as_ref().and_then(|e| e.search_path.clone());
        fixed.or_else(|| {
            let path = self.restore_search_path();
            (!path.is_empty()).then(|| OsString::from(path))
        })
    }

    pub(super) fn toggle_usage_collapsed(&mut self) {
        self.quota.settings.collapsed = !self.quota.settings.collapsed;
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

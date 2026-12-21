use super::{QuotaProvider, QuotaSnapshot, QuotaSource, WindowKind};

pub const STALE_AFTER_SECS: i64 = 30 * 60;
pub const LOW_REMAINING_PERCENT: f64 = 20.0;
const EXHAUSTED_REMAINING_PERCENT: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaLevel {
    Normal,
    Low,
    Exhausted,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedWindow {
    pub kind: WindowKind,
    pub remaining_percent: f64,
    pub level: QuotaLevel,
    pub resets_in_secs: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedQuota {
    pub provider: QuotaProvider,
    pub windows: Vec<ResolvedWindow>,
    pub age_secs: i64,
    pub stale: bool,
    pub source: QuotaSource,
    pub plan: Option<String>,
}

impl ResolvedQuota {
    #[must_use]
    pub fn worst_level(&self) -> QuotaLevel {
        let rank = |level: QuotaLevel| match level {
            QuotaLevel::Exhausted => 3,
            QuotaLevel::Low => 2,
            QuotaLevel::Normal => 1,
            QuotaLevel::Reset => 0,
        };
        self.windows
            .iter()
            .map(|w| w.level)
            .max_by_key(|level| rank(*level))
            .unwrap_or(QuotaLevel::Normal)
    }
}

fn level_for(remaining: f64) -> QuotaLevel {
    if remaining <= EXHAUSTED_REMAINING_PERCENT {
        QuotaLevel::Exhausted
    } else if remaining < LOW_REMAINING_PERCENT {
        QuotaLevel::Low
    } else {
        QuotaLevel::Normal
    }
}

#[must_use]
pub fn resolve(snapshot: &QuotaSnapshot, now: i64) -> ResolvedQuota {
    let windows = snapshot
        .windows
        .iter()
        .map(|window| {
            let resets_in = window.resets_at.map(|at| at - now);
            if resets_in.is_some_and(|secs| secs <= 0) {
                return ResolvedWindow {
                    kind: window.kind,
                    remaining_percent: 100.0,
                    level: QuotaLevel::Reset,
                    resets_in_secs: None,
                };
            }
            let remaining = (100.0 - window.used_percent).clamp(0.0, 100.0);
            ResolvedWindow {
                kind: window.kind,
                remaining_percent: remaining,
                level: level_for(remaining),
                resets_in_secs: resets_in,
            }
        })
        .collect();
    let age_secs = (now - snapshot.observed_at).max(0);
    ResolvedQuota {
        provider: snapshot.provider,
        windows,
        age_secs,
        stale: age_secs > STALE_AFTER_SECS,
        source: snapshot.source,
        plan: snapshot.plan.clone(),
    }
}

#[must_use]
pub fn format_countdown(secs: i64) -> String {
    let secs = secs.max(0);
    let (days, hours, minutes) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    match (days, hours, minutes) {
        (0, 0, 0) => "<1m".to_owned(),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

#[must_use]
pub fn format_age(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        "just now".to_owned()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

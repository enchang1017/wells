use regex::Regex;
use serde_json::Value;

use super::parse::{claude_windows, epoch_secs, number, percent_from_ambiguous, snapshot};
use super::{
    QuotaProvider, QuotaSnapshot, QuotaSource, QuotaWindow, WindowKind, parse_duration_text,
};

fn pick<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| value.get(*k).filter(|v| !v.is_null()))
}

#[must_use]
pub fn parse_claude_usage(raw: &str, observed_at: i64) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    snapshot(
        QuotaProvider::Claude,
        claude_windows(&value),
        observed_at,
        QuotaSource::Api,
        None,
    )
}

#[must_use]
pub fn parse_gemini_quota(raw: &str, observed_at: i64) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let worst = value
        .get("buckets")?
        .as_array()?
        .iter()
        .filter_map(|bucket| {
            let fraction = number(bucket.get("remainingFraction")?)?.clamp(0.0, 1.0);
            Some((fraction, bucket))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    let window = QuotaWindow {
        kind: WindowKind::Daily,
        used_percent: (1.0 - worst.0) * 100.0,
        resets_at: worst.1.get("resetTime").and_then(epoch_secs),
    };
    snapshot(
        QuotaProvider::Gemini,
        vec![window],
        observed_at,
        QuotaSource::Api,
        worst
            .1
            .get("modelId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    )
}

fn codex_api_window(raw: &Value, fallback: WindowKind) -> Option<QuotaWindow> {
    let used = number(pick(raw, &["usedPercent", "used_percent"])?)?;
    let kind = pick(
        raw,
        &["windowDurationMins", "window_minutes", "windowMinutes"],
    )
    .and_then(Value::as_u64)
    .and_then(|m| u32::try_from(m).ok())
    .map_or(fallback, WindowKind::from_minutes);
    Some(QuotaWindow {
        kind,
        used_percent: percent_from_ambiguous(used),
        resets_at: pick(raw, &["resetsAt", "resets_at"]).and_then(epoch_secs),
    })
}

#[must_use]
pub fn parse_codex_rate_limits(raw: &str, observed_at: i64) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let result = value.get("result").unwrap_or(&value);
    let limits = pick(result, &["rateLimits", "rate_limits"]).unwrap_or(result);
    let windows = [
        ("primary", WindowKind::FiveHour),
        ("secondary", WindowKind::Weekly),
    ]
    .iter()
    .filter_map(|(key, fallback)| codex_api_window(limits.get(*key)?, *fallback))
    .collect();
    let plan = pick(limits, &["planType", "plan_type"])
        .or_else(|| pick(result, &["planType", "plan_type"]))
        .and_then(Value::as_str)
        .map(str::to_owned);
    snapshot(
        QuotaProvider::Codex,
        windows,
        observed_at,
        QuotaSource::Api,
        plan,
    )
}

fn agy_kind(line: &str) -> Option<WindowKind> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("5h") || lower.contains("5-hour") || lower.contains("5 hour") {
        Some(WindowKind::FiveHour)
    } else if lower.contains("week") || lower.contains("7d") || lower.contains("7-day") {
        Some(WindowKind::Weekly)
    } else if lower.contains("daily") || lower.contains("day") {
        Some(WindowKind::Daily)
    } else {
        None
    }
}

fn agy_line(line: &str, percent: &Regex, resets: &Regex, now: i64) -> Option<QuotaWindow> {
    let kind = agy_kind(line)?;
    let value: f64 = percent.captures(line)?.get(1)?.as_str().parse().ok()?;
    let lower = line.to_ascii_lowercase();
    let remaining = lower.contains("remaining") || lower.contains("left");
    let used = if remaining { 100.0 - value } else { value };
    let resets_at = resets
        .captures(line)
        .and_then(|c| parse_duration_text(&c.get(1)?.as_str().replace(' ', "")))
        .map(|secs| now + secs);
    Some(QuotaWindow {
        kind,
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
    })
}

#[must_use]
pub fn parse_agy_usage(raw: &str, now: i64) -> Option<QuotaSnapshot> {
    let percent = Regex::new(r"(\d+(?:\.\d+)?)\s*%").ok()?;
    let resets = Regex::new(r"(?i)resets?\s+in\s+((?:\d+\s*[dhms]\s*)+)").ok()?;
    let mut windows: Vec<QuotaWindow> = Vec::new();
    for line in raw.lines() {
        if let Some(window) = agy_line(line, &percent, &resets, now)
            && !windows.iter().any(|w| w.kind == window.kind)
        {
            windows.push(window);
        }
    }
    snapshot(
        QuotaProvider::Antigravity,
        windows,
        now,
        QuotaSource::Api,
        None,
    )
}

fn cursor_used_percent(plan: &Value) -> Option<f64> {
    if let Some(percent) = pick(plan, &["totalPercentUsed", "percentUsed"]).and_then(number) {
        return Some(percent_from_ambiguous(percent));
    }
    let used = number(pick(plan, &["used"])?)?;
    let limit = number(pick(plan, &["limit"])?)?;
    (limit > 0.0).then(|| (used / limit * 100.0).clamp(0.0, 100.0))
}

#[must_use]
pub fn parse_cursor_summary(raw: &str, observed_at: i64) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let plan = value.get("individualUsage")?.get("plan")?;
    let window = QuotaWindow {
        kind: WindowKind::BillingPeriod,
        used_percent: cursor_used_percent(plan)?,
        resets_at: pick(&value, &["billingCycleEnd"]).and_then(epoch_secs),
    };
    snapshot(
        QuotaProvider::Cursor,
        vec![window],
        observed_at,
        QuotaSource::Api,
        pick(&value, &["membershipType"])
            .and_then(Value::as_str)
            .map(str::to_owned),
    )
}

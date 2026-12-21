use serde_json::{Value, json};

use super::{QuotaProvider, QuotaSnapshot, QuotaSource, QuotaWindow, WindowKind};
use crate::provider_history::{civil_from_days, days_from_civil, parse_rfc3339_ms};

const GROK_BILLING_MSG: &str = "billing: fetched credits config";
const AGY_QUOTA_MARK: &str = "Individual quota reached";
const AGY_RESETS_MARK: &str = "Resets in ";
const FIVE_HOURS_SECS: i64 = 5 * 3600;
const MS_THRESHOLD: f64 = 1.0e12;

pub(super) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

pub(super) fn epoch_secs(value: &Value) -> Option<i64> {
    match value {
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(n) => epoch_from_number(n),
            Err(_) => parse_rfc3339_ms(s).and_then(|ms| i64::try_from(ms / 1000).ok()),
        },
        other => number(other).and_then(epoch_from_number),
    }
}

fn epoch_from_number(n: f64) -> Option<i64> {
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let secs = if n >= MS_THRESHOLD { n / 1000.0 } else { n };
    Some(secs as i64)
}

#[must_use]
pub fn percent_from_ambiguous(value: f64) -> f64 {
    let scaled = if value > 0.0 && value < 1.0 {
        value * 100.0
    } else {
        value
    };
    scaled.clamp(0.0, 100.0)
}

pub(super) fn snapshot(
    provider: QuotaProvider,
    windows: Vec<QuotaWindow>,
    observed_at: i64,
    source: QuotaSource,
    plan: Option<String>,
) -> Option<QuotaSnapshot> {
    (!windows.is_empty()).then_some(QuotaSnapshot {
        provider,
        windows,
        observed_at,
        source,
        plan: plan.filter(|p| !p.trim().is_empty()),
    })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn codex_window(raw: &Value, fallback: WindowKind, observed_at: i64) -> Option<QuotaWindow> {
    let used = number(raw.get("used_percent")?)?;
    let kind = raw
        .get("window_minutes")
        .and_then(Value::as_u64)
        .and_then(|m| u32::try_from(m).ok())
        .map_or(fallback, WindowKind::from_minutes);
    let resets_at = raw.get("resets_at").and_then(epoch_secs).or_else(|| {
        raw.get("resets_in_seconds")
            .and_then(number)
            .map(|secs| observed_at + secs as i64)
    });
    Some(QuotaWindow {
        kind,
        used_percent: percent_from_ambiguous(used),
        resets_at,
    })
}

#[must_use]
pub fn parse_codex_line(line: &str) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("type")?.as_str()? != "event_msg" {
        return None;
    }
    let payload = value.get("payload")?;
    if payload.get("type")?.as_str()? != "token_count" {
        return None;
    }
    let limits = payload.get("rate_limits").filter(|l| l.is_object())?;
    let observed_at = epoch_secs(value.get("timestamp")?)?;
    let windows = [
        ("primary", WindowKind::FiveHour),
        ("secondary", WindowKind::Weekly),
    ]
    .iter()
    .filter_map(|(key, fallback)| codex_window(limits.get(*key)?, *fallback, observed_at))
    .collect();
    snapshot(
        QuotaProvider::Codex,
        windows,
        observed_at,
        QuotaSource::Local,
        limits.get("plan_type").and_then(text),
    )
}

#[must_use]
pub fn parse_codex_tail(text: &str) -> Option<QuotaSnapshot> {
    text.lines().rev().find_map(parse_codex_line)
}

fn claude_window(raw: Option<&Value>, kind: WindowKind) -> Option<QuotaWindow> {
    let raw = raw?;
    let used = raw
        .get("used_percentage")
        .or_else(|| raw.get("utilization"))
        .and_then(number)?;
    Some(QuotaWindow {
        kind,
        used_percent: percent_from_ambiguous(used),
        resets_at: raw.get("resets_at").and_then(epoch_secs),
    })
}

pub(super) fn claude_windows(limits: &Value) -> Vec<QuotaWindow> {
    [
        ("five_hour", WindowKind::FiveHour),
        ("seven_day", WindowKind::Weekly),
    ]
    .iter()
    .filter_map(|(key, kind)| claude_window(limits.get(*key), *kind))
    .collect()
}

#[must_use]
pub fn parse_claude_statusline(raw: &str, observed_at: i64) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let limits = value.get("rate_limits").filter(|l| l.is_object())?;
    snapshot(
        QuotaProvider::Claude,
        claude_windows(limits),
        observed_at,
        QuotaSource::Local,
        None,
    )
}

#[must_use]
pub fn claude_capture_json(statusline_stdin: &str, now: i64) -> Option<String> {
    let value: Value = serde_json::from_str(statusline_stdin.trim()).ok()?;
    let limits = value.get("rate_limits").filter(|l| l.is_object())?;
    if claude_windows(limits).is_empty() {
        return None;
    }
    Some(json!({ "rate_limits": limits, "observed_at": now }).to_string())
}

#[must_use]
pub fn parse_claude_capture(raw: &str) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let observed_at = value.get("observed_at").and_then(epoch_secs)?;
    let limits = value.get("rate_limits").filter(|l| l.is_object())?;
    snapshot(
        QuotaProvider::Claude,
        claude_windows(limits),
        observed_at,
        QuotaSource::Local,
        None,
    )
}

fn grok_kind(period_type: Option<&str>) -> WindowKind {
    match period_type.unwrap_or_default() {
        t if t.contains("WEEKLY") => WindowKind::Weekly,
        t if t.contains("DAILY") => WindowKind::Daily,
        _ => WindowKind::BillingPeriod,
    }
}

#[must_use]
pub fn parse_grok_line(line: &str) -> Option<QuotaSnapshot> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("msg")?.as_str()? != GROK_BILLING_MSG {
        return None;
    }
    let ctx = value.get("ctx")?;
    let config = ctx.get("config")?;
    let used = number(config.get("creditUsagePercent")?)?;
    let period = config.get("currentPeriod");
    let resets_at = period
        .and_then(|p| p.get("end"))
        .and_then(epoch_secs)
        .or_else(|| config.get("billingPeriodEnd").and_then(epoch_secs));
    let window = QuotaWindow {
        kind: grok_kind(period.and_then(|p| p.get("type")).and_then(Value::as_str)),
        used_percent: percent_from_ambiguous(used),
        resets_at,
    };
    snapshot(
        QuotaProvider::Grok,
        vec![window],
        value.get("ts").and_then(epoch_secs)?,
        QuotaSource::Local,
        ctx.get("subscriptionTier").and_then(text),
    )
}

#[must_use]
pub fn parse_grok_tail(text: &str) -> Option<QuotaSnapshot> {
    text.lines().rev().find_map(parse_grok_line)
}

#[must_use]
pub fn parse_duration_text(raw: &str) -> Option<i64> {
    let mut total = 0_i64;
    let mut digits = String::new();
    let mut seen = false;
    for c in raw.trim().chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            'd' => 86_400,
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        let value: i64 = digits.parse().ok()?;
        total = total.checked_add(value.checked_mul(unit)?)?;
        digits.clear();
        seen = true;
    }
    (seen && digits.is_empty()).then_some(total)
}

fn glog_epoch(prefix: &str, now: i64, utc_offset: i64) -> Option<i64> {
    let mut parts = prefix.split_whitespace();
    let head = parts.next()?;
    let clock = parts.next()?;
    let date = head.get(1..5)?;
    if !head.starts_with(['I', 'W', 'E', 'F']) || head.len() != 5 {
        return None;
    }
    let month: u32 = date.get(0..2)?.parse().ok()?;
    let day: u32 = date.get(2..4)?.parse().ok()?;
    let mut hms = clock.split('.').next()?.split(':');
    let h: i64 = hms.next()?.parse().ok()?;
    let m: i64 = hms.next()?.parse().ok()?;
    let s: i64 = hms.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let (year, _, _) = civil_from_days((now + utc_offset).div_euclid(86_400));
    let at = |y: i64| days_from_civil(y, month, day) * 86_400 + h * 3600 + m * 60 + s - utc_offset;
    let guess = at(year);
    Some(if guess > now + 86_400 {
        at(year - 1)
    } else {
        guess
    })
}

fn line_epoch(line: &str, now: i64, utc_offset: i64) -> Option<i64> {
    if let Some(at) = glog_epoch(line, now, utc_offset) {
        return Some(at);
    }
    let first = line.split_whitespace().next()?.trim_matches(['[', ']']);
    parse_rfc3339_ms(first).and_then(|ms| i64::try_from(ms / 1000).ok())
}

#[must_use]
pub fn parse_antigravity_line(line: &str, now: i64, utc_offset: i64) -> Option<QuotaSnapshot> {
    if !line.contains(AGY_QUOTA_MARK) {
        return None;
    }
    let after = &line[line.find(AGY_RESETS_MARK)? + AGY_RESETS_MARK.len()..];
    let token = after
        .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
        .next()?
        .trim_end_matches('.');
    let wait = parse_duration_text(token)?;
    let observed_at = line_epoch(line, now, utc_offset)?;
    let kind = if wait <= FIVE_HOURS_SECS {
        WindowKind::FiveHour
    } else {
        WindowKind::Weekly
    };
    let window = QuotaWindow {
        kind,
        used_percent: 100.0,
        resets_at: Some(observed_at + wait),
    };
    snapshot(
        QuotaProvider::Antigravity,
        vec![window],
        observed_at,
        QuotaSource::Local,
        None,
    )
}

#[must_use]
pub fn parse_antigravity_tail(text: &str, now: i64, utc_offset: i64) -> Option<QuotaSnapshot> {
    text.lines()
        .rev()
        .find_map(|line| parse_antigravity_line(line, now, utc_offset))
}

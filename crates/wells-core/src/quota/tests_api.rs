use super::*;

const T0: i64 = 1_766_400_000;

#[test]
fn claude_usage_reply_with_iso_resets_and_nulls() {
    let raw = r#"{"five_hour":{"utilization":37.0,"resets_at":"2025-12-22T13:40:00.000+00:00"},"seven_day":{"utilization":12,"resets_at":null},"seven_day_opus":null}"#;
    let snap = parse_claude_usage(raw, T0).expect("parsed");
    assert_eq!(snap.source, QuotaSource::Api);
    assert_eq!(snap.windows[0].resets_at, Some(T0 + 3 * 3600));
    assert!((snap.windows[0].used_percent - 37.0).abs() < 1e-9);
    assert_eq!(snap.windows[1].resets_at, None);
    let fraction = r#"{"five_hour":{"utilization":0.5,"resets_at":null}}"#;
    assert!(
        (parse_claude_usage(fraction, T0).expect("p").windows[0].used_percent - 50.0).abs() < 1e-9
    );
    assert!(parse_claude_usage(r#"{"five_hour":null}"#, T0).is_none());
}

#[test]
fn gemini_quota_uses_the_tightest_bucket() {
    let raw = r#"{"buckets":[{"modelId":"gemini-2.5-flash","remainingFraction":0.9,"resetTime":"2025-12-23T00:00:00Z"},{"modelId":"gemini-2.5-pro","remainingFraction":0.25,"resetTime":"2025-12-23T00:00:00Z","tokenType":"REQUESTS"},{"modelId":"broken"}]}"#;
    let snap = parse_gemini_quota(raw, T0).expect("parsed");
    assert_eq!(snap.provider, QuotaProvider::Gemini);
    assert_eq!(snap.plan.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(snap.windows[0].kind, WindowKind::Daily);
    assert!((snap.windows[0].used_percent - 75.0).abs() < 1e-9);
    assert_eq!(snap.windows[0].resets_at, Some(1_766_448_000));
    assert!(parse_gemini_quota(r#"{"buckets":[]}"#, T0).is_none());
    assert!(parse_gemini_quota("{}", T0).is_none());
}

#[test]
fn codex_app_server_reply_in_camel_or_snake_case() {
    let camel = r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":30,"windowDurationMins":300,"resetsAt":1766410000},"secondary":{"usedPercent":61.5,"windowDurationMins":10080,"resetsAt":1766900000},"planType":"pro"}}}"#;
    let snap = parse_codex_rate_limits(camel, T0).expect("camel");
    assert_eq!(snap.source, QuotaSource::Api);
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[1].kind, WindowKind::Weekly);
    assert_eq!(snap.plan.as_deref(), Some("pro"));
    let snake = r#"{"rate_limits":{"primary":{"used_percent":5,"window_minutes":300,"resets_at":1766410000}}}"#;
    assert_eq!(
        parse_codex_rate_limits(snake, T0).expect("snake").windows[0].resets_at,
        Some(1_766_410_000)
    );
    assert!(parse_codex_rate_limits(r#"{"id":2,"result":{}}"#, T0).is_none());
}

#[test]
fn agy_usage_text_reads_used_or_remaining_lines() {
    let text = "Antigravity usage\n  5-hour limit:   42% used   (resets in 2h 10m)\n  Weekly limit:   80% remaining, resets in 3d\n  Credits: 12\n";
    let snap = parse_agy_usage(text, T0).expect("parsed");
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[0].kind, WindowKind::FiveHour);
    assert!((snap.windows[0].used_percent - 42.0).abs() < 1e-9);
    assert_eq!(snap.windows[0].resets_at, Some(T0 + 2 * 3600 + 600));
    assert!((snap.windows[1].used_percent - 20.0).abs() < 1e-9);
    assert_eq!(snap.windows[1].resets_at, Some(T0 + 3 * 86_400));
    assert!(parse_agy_usage("Not logged in", T0).is_none());
}

#[test]
fn cursor_summary_from_used_and_limit_or_percent() {
    let raw = r#"{"billingCycleStart":"2025-12-01T00:00:00.000Z","billingCycleEnd":"2026-01-01T00:00:00.000Z","membershipType":"pro","individualUsage":{"plan":{"enabled":true,"used":300,"limit":400,"remaining":100}}}"#;
    let snap = parse_cursor_summary(raw, T0).expect("parsed");
    assert_eq!(snap.windows[0].kind, WindowKind::BillingPeriod);
    assert!((snap.windows[0].used_percent - 75.0).abs() < 1e-9);
    assert_eq!(snap.windows[0].resets_at, Some(1_767_225_600));
    assert_eq!(snap.plan.as_deref(), Some("pro"));
    let percent = r#"{"individualUsage":{"plan":{"totalPercentUsed":12.5}}}"#;
    assert!(
        (parse_cursor_summary(percent, T0).expect("p").windows[0].used_percent - 12.5).abs() < 1e-9
    );
    let zero = r#"{"individualUsage":{"plan":{"used":3,"limit":0}}}"#;
    assert!(parse_cursor_summary(zero, T0).is_none());
}

#[test]
fn api_parsers_never_panic_on_junk() {
    for raw in [
        "",
        "{",
        "[]",
        "null",
        r#"{"buckets":[{"remainingFraction":"x"}]}"#,
        "100% used 5h resets in 99999999999999999999d",
    ] {
        let _ = parse_claude_usage(raw, T0);
        let _ = parse_gemini_quota(raw, T0);
        let _ = parse_codex_rate_limits(raw, T0);
        let _ = parse_agy_usage(raw, T0);
        let _ = parse_cursor_summary(raw, T0);
    }
}

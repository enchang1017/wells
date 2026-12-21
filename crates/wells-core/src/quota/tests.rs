use std::path::Path;

use super::*;

const T0: i64 = 1_766_400_000;

fn codex_line(rate_limits: &str) -> String {
    format!(
        r#"{{"timestamp":"2025-12-22T10:40:00.000Z","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{rate_limits}}}}}"#
    )
}

#[test]
fn codex_line_with_both_windows_and_plan() {
    let line = codex_line(
        r#"{"limit_id":"x","primary":{"used_percent":21.5,"window_minutes":300,"resets_at":1766410000},"secondary":{"used_percent":64.0,"window_minutes":10080,"resets_at":1766900000},"credits":null,"plan_type":"plus","rate_limit_reached_type":null}"#,
    );
    let snap = parse_codex_line(&line).expect("parsed");
    assert_eq!(snap.provider, QuotaProvider::Codex);
    assert_eq!(snap.observed_at, 1_766_400_000);
    assert_eq!(snap.plan.as_deref(), Some("plus"));
    assert_eq!(snap.source, QuotaSource::Local);
    assert_eq!(
        snap.windows,
        vec![
            QuotaWindow {
                kind: WindowKind::FiveHour,
                used_percent: 21.5,
                resets_at: Some(1_766_410_000)
            },
            QuotaWindow {
                kind: WindowKind::Weekly,
                used_percent: 64.0,
                resets_at: Some(1_766_900_000)
            },
        ]
    );
}

#[test]
fn codex_old_resets_in_seconds_is_relative_to_the_line_timestamp() {
    let line = codex_line(
        r#"{"primary":{"used_percent":10,"window_minutes":300,"resets_in_seconds":600},"secondary":{"used_percent":5,"window_minutes":10080,"resets_in_seconds":7200}}"#,
    );
    let snap = parse_codex_line(&line).expect("parsed");
    assert_eq!(snap.windows[0].resets_at, Some(T0 + 600));
    assert_eq!(snap.windows[1].resets_at, Some(T0 + 7200));
}

#[test]
fn codex_missing_fields_keep_what_is_there() {
    let line = codex_line(r#"{"primary":{"used_percent":40}}"#);
    let snap = parse_codex_line(&line).expect("parsed");
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(snap.windows[0].kind, WindowKind::FiveHour);
    assert_eq!(snap.windows[0].resets_at, None);
    assert_eq!(snap.plan, None);
    let odd = codex_line(r#"{"primary":{"used_percent":40,"window_minutes":60}}"#);
    assert_eq!(
        parse_codex_line(&odd).expect("parsed").windows[0].kind,
        WindowKind::Minutes(60)
    );
}

#[test]
fn codex_lines_without_limits_or_of_other_types_are_skipped() {
    assert!(parse_codex_line(&codex_line("null")).is_none());
    assert!(parse_codex_line(&codex_line("{}")).is_none());
    assert!(
        parse_codex_line(r#"{"type":"response_item","payload":{"type":"token_count"}}"#).is_none()
    );
    let no_time = r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":1}}}}"#;
    assert!(parse_codex_line(no_time).is_none());
}

#[test]
fn codex_tail_uses_the_last_line_with_limits_and_ignores_a_cut_first_line() {
    let old = codex_line(r#"{"primary":{"used_percent":1,"window_minutes":300}}"#);
    let new = codex_line(r#"{"primary":{"used_percent":77,"window_minutes":300}}"#);
    let tail = format!(
        "{}\n{old}\n{new}\n{}\n",
        &old[20..],
        r#"{"type":"event_msg","payload":{"type":"agent_message"}}"#
    );
    let snap = parse_codex_tail(&tail).expect("parsed");
    assert!((snap.windows[0].used_percent - 77.0).abs() < f64::EPSILON);
}

#[test]
fn claude_statusline_payload_with_one_or_two_windows() {
    let both = r#"{"model":{"id":"x"},"rate_limits":{"five_hour":{"used_percentage":21,"resets_at":1766410000},"seven_day":{"used_percentage":48.5,"resets_at":1766900000}}}"#;
    let snap = parse_claude_statusline(both, T0).expect("parsed");
    assert_eq!(snap.provider, QuotaProvider::Claude);
    assert_eq!(snap.observed_at, T0);
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[1].kind, WindowKind::Weekly);
    let weekly_only = r#"{"rate_limits":{"seven_day":{"used_percentage":90}}}"#;
    let snap = parse_claude_statusline(weekly_only, T0).expect("parsed");
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(snap.windows[0].resets_at, None);
    assert!(parse_claude_statusline(r#"{"rate_limits":{}}"#, T0).is_none());
    assert!(parse_claude_statusline(r#"{"model":{}}"#, T0).is_none());
}

#[test]
fn claude_capture_round_trips_through_the_state_file_format() {
    let stdin = r#"{"session_id":"s","rate_limits":{"five_hour":{"used_percentage":30,"resets_at":1766410000}}}"#;
    let body = claude_capture_json(stdin, T0).expect("capture");
    assert!(!body.contains("session_id"));
    let snap = parse_claude_capture(&body).expect("parsed");
    assert_eq!(snap.observed_at, T0);
    assert!((snap.windows[0].used_percent - 30.0).abs() < f64::EPSILON);
    assert!(claude_capture_json(r#"{"model":{}}"#, T0).is_none());
    assert!(
        parse_claude_capture(r#"{"rate_limits":{"five_hour":{"used_percentage":1}}}"#).is_none()
    );
}

#[test]
fn percents_given_as_fractions_are_scaled_and_clamped() {
    assert!((percent_from_ambiguous(0.25) - 25.0).abs() < 1e-9);
    assert!((percent_from_ambiguous(25.0) - 25.0).abs() < 1e-9);
    assert!((percent_from_ambiguous(140.0) - 100.0).abs() < 1e-9);
    assert!(percent_from_ambiguous(-3.0).abs() < 1e-9);
    let fraction = r#"{"rate_limits":{"five_hour":{"used_percentage":0.4}}}"#;
    let snap = parse_claude_statusline(fraction, T0).expect("parsed");
    assert!((snap.windows[0].used_percent - 40.0).abs() < 1e-9);
}

fn grok_line(percent: &str) -> String {
    format!(
        r#"{{"ts":"2025-12-22T10:40:00.000Z","src":"billing","pid":1,"ver":"1","lvl":"info","msg":"billing: fetched credits config","ctx":{{"config":{{"creditUsagePercent":{percent},"currentPeriod":{{"type":"USAGE_PERIOD_TYPE_WEEKLY","start":"2025-12-20T16:06:04.070+00:00","end":"2025-12-27T16:06:04.070+00:00"}},"billingPeriodStart":"2025-12-20T16:06:04.070+00:00","billingPeriodEnd":"2025-12-27T16:06:04.070+00:00"}},"subscriptionTier":"SuperGrok"}}}}"#
    )
}

#[test]
fn grok_billing_record_gives_one_period_window() {
    let snap = parse_grok_line(&grok_line("12.5")).expect("parsed");
    assert_eq!(snap.provider, QuotaProvider::Grok);
    assert_eq!(snap.observed_at, T0);
    assert_eq!(snap.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(snap.windows[0].kind, WindowKind::Weekly);
    assert_eq!(snap.windows[0].resets_at, Some(1_766_851_564));
    assert!((snap.windows[0].used_percent - 12.5).abs() < 1e-9);
}

#[test]
fn grok_without_a_period_type_uses_the_billing_end() {
    let line = r#"{"ts":"2025-12-22T10:40:00Z","msg":"billing: fetched credits config","ctx":{"config":{"creditUsagePercent":3,"billingPeriodEnd":"2025-12-27T16:06:04Z"}}}"#;
    let snap = parse_grok_line(line).expect("parsed");
    assert_eq!(snap.windows[0].kind, WindowKind::BillingPeriod);
    assert_eq!(snap.windows[0].resets_at, Some(1_766_851_564));
    assert_eq!(snap.plan, None);
    let tail = format!("{}\n{}\n", grok_line("50"), r#"{"msg":"other"}"#);
    assert!((parse_grok_tail(&tail).expect("tail").windows[0].used_percent - 50.0).abs() < 1e-9);
    assert!(parse_grok_line(r#"{"msg":"billing: fetched credits config","ctx":{}}"#).is_none());
}

#[test]
fn durations_parse_in_any_unit_order() {
    assert_eq!(parse_duration_text("3h44m4s"), Some(3 * 3600 + 44 * 60 + 4));
    assert_eq!(parse_duration_text("2d1h"), Some(2 * 86_400 + 3600));
    assert_eq!(parse_duration_text("45s"), Some(45));
    assert_eq!(parse_duration_text("12"), None);
    assert_eq!(parse_duration_text("3x"), None);
    assert_eq!(parse_duration_text(""), None);
}

const AGY_429: &str = "E1222 10:40:00.889340  350305 errorreport.go:282] agent executor error: transport error (ResourceExhausted, HTTP 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h44m4s.: RESOURCE_EXHAUSTED (code 429)";

#[test]
fn antigravity_429_means_used_up_until_the_reset() {
    let snap = parse_antigravity_line(AGY_429, T0 + 60, 0).expect("parsed");
    assert_eq!(snap.provider, QuotaProvider::Antigravity);
    assert_eq!(snap.observed_at, T0);
    let window = snap.windows[0];
    assert_eq!(window.kind, WindowKind::FiveHour);
    assert!((window.used_percent - 100.0).abs() < 1e-9);
    assert_eq!(window.resets_at, Some(T0 + 3 * 3600 + 44 * 60 + 4));
    let local = parse_antigravity_line(AGY_429, T0 + 60, 8 * 3600).expect("parsed");
    assert_eq!(local.observed_at, T0 - 8 * 3600);
}

#[test]
fn antigravity_long_waits_are_weekly_and_lines_from_last_year_roll_back() {
    let weekly = AGY_429.replace("3h44m4s", "2d3h");
    assert_eq!(
        parse_antigravity_line(&weekly, T0, 0)
            .expect("parsed")
            .windows[0]
            .kind,
        WindowKind::Weekly
    );
    let january = 1_767_312_000;
    let snap = parse_antigravity_line(AGY_429, january, 0).expect("parsed");
    assert!(snap.observed_at < january && january - snap.observed_at < 40 * 86_400);
    let iso = "2025-12-22T10:40:00Z ERROR Individual quota reached. Resets in 10m.";
    assert_eq!(
        parse_antigravity_line(iso, T0, 0).expect("iso").windows[0].resets_at,
        Some(T0 + 600)
    );
    assert!(parse_antigravity_line("E1222 10:40:00.1 x] other error", T0, 0).is_none());
    let tail = format!("{AGY_429}\nI1222 10:41:00.0 1 x] ok\n");
    assert!(parse_antigravity_tail(&tail, T0, 0).is_some());
}

#[test]
fn malformed_input_never_panics() {
    let junk = [
        "",
        "{",
        "null",
        "[]",
        "\u{0}\u{ffff}",
        r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":"NaN"}}},"timestamp":"x"}"#,
        r#"{"rate_limits":{"five_hour":{"used_percentage":"lots","resets_at":-5}}}"#,
        "E9999 99:99:99 Individual quota reached Resets in 99999999999999999999h",
        "Individual quota reached. Resets in",
        "E12",
    ];
    for raw in junk {
        let _ = parse_codex_line(raw);
        let _ = parse_codex_tail(raw);
        let _ = parse_claude_statusline(raw, T0);
        let _ = parse_claude_capture(raw);
        let _ = claude_capture_json(raw, T0);
        let _ = parse_grok_line(raw);
        let _ = parse_antigravity_line(raw, T0, 0);
        let _ = parse_duration_text(raw);
        let _ = decode_chain(raw);
    }
}

fn snap(windows: Vec<QuotaWindow>, observed_at: i64) -> QuotaSnapshot {
    QuotaSnapshot {
        provider: QuotaProvider::Codex,
        windows,
        observed_at,
        source: QuotaSource::Local,
        plan: None,
    }
}

fn window(used: f64, resets_at: Option<i64>) -> QuotaWindow {
    QuotaWindow {
        kind: WindowKind::FiveHour,
        used_percent: used,
        resets_at,
    }
}

#[test]
fn resolve_levels_follow_remaining_percent() {
    let s = snap(
        vec![
            window(10.0, Some(T0 + 3600)),
            window(85.0, None),
            window(100.0, Some(T0 + 60)),
        ],
        T0,
    );
    let r = resolve(&s, T0);
    let levels: Vec<_> = r.windows.iter().map(|w| w.level).collect();
    assert_eq!(
        levels,
        [QuotaLevel::Normal, QuotaLevel::Low, QuotaLevel::Exhausted]
    );
    assert_eq!(r.windows[0].resets_in_secs, Some(3600));
    assert!((r.windows[0].remaining_percent - 90.0).abs() < 1e-9);
    assert_eq!(r.worst_level(), QuotaLevel::Exhausted);
    assert!(!r.stale);
}

#[test]
fn resolve_treats_a_passed_reset_as_full_again() {
    let s = snap(vec![window(99.0, Some(T0 - 1))], T0 - 7200);
    let r = resolve(&s, T0);
    assert_eq!(r.windows[0].level, QuotaLevel::Reset);
    assert!((r.windows[0].remaining_percent - 100.0).abs() < 1e-9);
    assert_eq!(r.windows[0].resets_in_secs, None);
    assert_eq!(r.age_secs, 7200);
    assert!(r.stale);
    assert_eq!(r.worst_level(), QuotaLevel::Reset);
}

#[test]
fn resolve_marks_old_snapshots_stale_and_clock_skew_is_not_negative() {
    let fresh = resolve(&snap(vec![window(1.0, None)], T0 - STALE_AFTER_SECS), T0);
    assert!(!fresh.stale);
    let old = resolve(
        &snap(vec![window(1.0, None)], T0 - STALE_AFTER_SECS - 1),
        T0,
    );
    assert!(old.stale);
    let future = resolve(&snap(vec![window(1.0, None)], T0 + 50), T0);
    assert_eq!(future.age_secs, 0);
}

#[test]
fn countdowns_and_ages_read_naturally() {
    assert_eq!(format_countdown(30), "<1m");
    assert_eq!(format_countdown(125), "2m");
    assert_eq!(format_countdown(3 * 3600 + 44 * 60), "3h 44m");
    assert_eq!(format_countdown(2 * 86_400 + 5 * 3600), "2d 5h");
    assert_eq!(format_countdown(4 * 86_400 + 59), "4d");
    assert_eq!(format_countdown(3600), "1h");
    assert_eq!(format_age(10), "just now");
    assert_eq!(format_age(300), "5m ago");
    assert_eq!(format_age(7200), "2h ago");
    assert_eq!(format_age(3 * 86_400), "3d ago");
}

#[test]
fn window_labels() {
    assert_eq!(WindowKind::from_minutes(300), WindowKind::FiveHour);
    assert_eq!(WindowKind::from_minutes(10080), WindowKind::Weekly);
    assert_eq!(WindowKind::from_minutes(1440), WindowKind::Daily);
    assert_eq!(WindowKind::Minutes(120).label(), "2h");
    assert_eq!(WindowKind::Minutes(45).label(), "45m");
}

#[test]
fn chain_encoding_round_trips_shell_text() {
    for raw in [
        "",
        "a",
        "ab",
        "abc",
        "bash -c 'echo \"$PWD\"' | head -1 && ~/bin/x.sh ✓",
    ] {
        let encoded = encode_chain(raw);
        assert!(
            encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(decode_chain(&encoded).as_deref(), Some(raw));
    }
    assert_eq!(decode_chain("not base64!"), None);
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn settings_are_added_only_to_plain_claude_launches() {
    let added = inject_settings_arg(&argv(&["claude", "--resume", "x"]), "{}").expect("added");
    assert_eq!(
        added,
        argv(&["claude", "--resume", "x", "--settings", "{}"])
    );
    let before_dashes =
        inject_settings_arg(&argv(&["/opt/bin/claude", "-p", "--", "--x"]), "{}").expect("added");
    assert_eq!(
        before_dashes,
        argv(&["/opt/bin/claude", "-p", "--settings", "{}", "--", "--x"])
    );
    assert!(inject_settings_arg(&argv(&["claude", "--settings", "a.json"]), "{}").is_none());
    assert!(inject_settings_arg(&argv(&["claude", "--settings=a.json"]), "{}").is_none());
    assert!(inject_settings_arg(&argv(&["codex"]), "{}").is_none());
    assert!(inject_settings_arg(&argv(&["zsh", "-lc", "claude"]), "{}").is_none());
    assert!(inject_settings_arg(&[], "{}").is_none());
}

#[test]
fn statusline_settings_quote_paths_and_carry_the_original_command() {
    let user = UserStatusLine {
        command: "~/.claude/line.sh --x 'y'".to_owned(),
        padding: Some(serde_json::json!(2)),
    };
    let raw = statusline_settings_json(
        Path::new("/Applications/We lls.app/wells"),
        Path::new("/tmp/st/quota/claude.json"),
        Some(&user),
    )
    .expect("json");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
    let line = &value["statusLine"];
    assert_eq!(line["type"], "command");
    assert_eq!(line["padding"], 2);
    let command = line["command"].as_str().expect("command");
    let words = shlex::split(command).expect("shell words");
    assert_eq!(words[0], "/Applications/We lls.app/wells");
    assert_eq!(words[1..4], ["quota", "statusline", "--out"]);
    assert_eq!(words[4], "/tmp/st/quota/claude.json");
    assert_eq!(words[5], "--chain");
    assert_eq!(
        decode_chain(&words[6]).as_deref(),
        Some(user.command.as_str())
    );
    let bare = statusline_settings_json(Path::new("/w"), Path::new("/o"), None).expect("json");
    assert!(!bare.contains("--chain") && !bare.contains("padding"));
}

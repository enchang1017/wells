//! Conservative silent-stuck and interactive-prompt detection for managed agent sessions.
//!
//! Avoids false positives on long builds, compilations, test runs, or idle shells by requiring
//! ALL of:
//! 1. Session process is `Running`.
//! 2. Semantic `AgentState` is `Working`.
//! 3. Time since last PTY output is `>= threshold` (`WELLS_STUCK_SECS`, default 90s; `0` disables).
//! 4. Trailing visible terminal lines match an explicit interactive prompt pattern
//!    (e.g., `[y/N]`, `(yes/no)`, `Approve ...?`, `Press Enter`, `Allow once / Deny`).

use std::time::Duration;

use wells_protocol::AgentState;

/// Default silence threshold in seconds before checking for an unhooked interactive prompt.
pub const DEFAULT_STUCK_THRESHOLD_SECS: u64 = 90;

/// Environment variable overriding the stuck-detection threshold in seconds (`0` disables).
pub const ENV_STUCK_SECS: &str = "WELLS_STUCK_SECS";

/// Number of trailing rendered screen lines inspected by the daemon sweep.
pub const STUCK_TRAILING_LINES: usize = 6;

const MIN_SWEEP_INTERVAL: Duration = Duration::from_millis(200);
const MAX_SWEEP_INTERVAL: Duration = Duration::from_secs(2);
const MAX_PROMPT_LINE_LEN: usize = 200;

/// Interactive prompt detected on a session's trailing screen output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedPrompt {
    /// Human-readable prompt line(s) explaining what input is expected.
    pub reason: String,
    /// Suggested quick-reply choices extracted from the prompt (e.g., `["y", "n"]`).
    pub choices: Vec<String>,
}

/// Parses an optional `WELLS_STUCK_SECS` value into a threshold duration.
///
/// - `None` or blank/invalid values fall back to [`DEFAULT_STUCK_THRESHOLD_SECS`].
/// - `"0"` disables stuck detection by returning `None`.
pub fn parse_stuck_threshold(raw: Option<&str>) -> Option<Duration> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS)),
        Some(value) => match value.parse::<u64>() {
            Ok(0) => None,
            Ok(secs) => Some(Duration::from_secs(secs)),
            Err(_) => Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS)),
        },
    }
}

/// Reads the stuck-detection threshold from [`ENV_STUCK_SECS`] (`0` disables; invalid falls back
/// to [`DEFAULT_STUCK_THRESHOLD_SECS`]).
pub fn stuck_threshold_from_env() -> Option<Duration> {
    let raw = std::env::var(ENV_STUCK_SECS).ok();
    parse_stuck_threshold(raw.as_deref())
}

/// Computes the daemon background sweep interval for a given threshold:
/// `min(threshold / 2, 2s)` clamped to `>= 200ms`.
pub fn sweep_interval_for_threshold(threshold: Duration) -> Duration {
    (threshold / 2)
        .min(MAX_SWEEP_INTERVAL)
        .max(MIN_SWEEP_INTERVAL)
}

/// Conservatively inspects trailing visible terminal lines for an explicit interactive prompt.
///
/// Blank trailing lines are ignored. Normal compiler, package-manager, test-runner, download,
/// log, and bare shell prompt lines return `None`.
pub fn detect_interactive_prompt(trailing_lines: &[String]) -> Option<DetectedPrompt> {
    let non_empty: Vec<&str> = trailing_lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    if non_empty.is_empty() {
        return None;
    }

    let mut effective_len = non_empty.len();
    if effective_len >= 2 && is_bare_input_cursor(non_empty[effective_len - 1]) {
        effective_len -= 1;
    }

    let last = non_empty[effective_len - 1];
    let prev = effective_len.checked_sub(2).map(|idx| non_empty[idx]);

    if let Some(detected) = match_prompt_line(last, prev) {
        return Some(detected);
    }

    // Fallback: numbered approval menu (e.g. "Approve tool?\n1. Allow once\n2. Deny").
    detect_numbered_approval_menu(&non_empty[..effective_len])
}

/// Evaluates whether a session should be inferred as needing human attention (`AgentState::Blocked`).
pub fn should_infer_needs_you(
    is_running: bool,
    state: AgentState,
    last_output_age: Duration,
    threshold: Option<Duration>,
    trailing_lines: &[String],
) -> Option<DetectedPrompt> {
    let threshold = threshold?;
    if !is_running || state != AgentState::Working {
        return None;
    }
    if last_output_age < threshold {
        return None;
    }
    detect_interactive_prompt(trailing_lines)
}

fn is_bare_input_cursor(line: &str) -> bool {
    matches!(line, ">" | ">>" | "›" | ":")
}

fn is_noise_line(line: &str) -> bool {
    if line.is_empty() || line.len() > MAX_PROMPT_LINE_LEN {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    const NOISE_PREFIXES: &[&str] = &[
        "compiling ",
        "checking ",
        "building ",
        "finished ",
        "downloading ",
        "downloaded ",
        "fetching ",
        "updating ",
        "locking ",
        "packaging ",
        "blocking waiting ",
        "running ",
        "test ",
        "warning:",
        "error:",
        "note:",
        "help:",
        "info ",
        "debug ",
        "warn ",
        "trace ",
        "npm warn",
        "npm notice",
        "npm info",
        "collected ",
        "added ",
        "//",
        "/*",
        "# ",
    ];
    if NOISE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    if lower.ends_with("... ok") || lower.ends_with("... failed") || lower.ends_with("... ignored")
    {
        return true;
    }
    false
}

fn is_shell_prompt_only(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if matches!(trimmed, "$" | "%" | "#" | "❯" | "➜" | "λ") {
        return true;
    }
    // Typical shell prompts: `user@host:~/dir$`, `~/project %`, `main ❯`, `➜  repo`.
    let ends_with_shell_sigil = trimmed.ends_with('$')
        || trimmed.ends_with('%')
        || trimmed.ends_with('#')
        || trimmed.ends_with('❯')
        || trimmed.ends_with('➜');
    ends_with_shell_sigil && !trimmed.contains('?')
}

fn match_prompt_line(line: &str, prev: Option<&str>) -> Option<DetectedPrompt> {
    if is_noise_line(line) || is_shell_prompt_only(line) {
        return None;
    }

    // 1. Explicit bracketed/parenthesized yes/no choices: [y/N], [Y/n], (y/n), (yes/no), etc.
    if let Some((token, choices)) = extract_bracketed_choices(line) {
        let remainder = line
            .replace(token, "")
            .trim_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '?' | '>' | '-'))
            .to_owned();
        let reason = if remainder.is_empty() {
            match prev.filter(|p| !is_noise_line(p) && !is_shell_prompt_only(p)) {
                Some(p) => format!("{p} {line}"),
                None => line.to_owned(),
            }
        } else {
            line.to_owned()
        };
        return Some(DetectedPrompt { reason, choices });
    }

    // 2. Slash-separated explicit approval choices: "Allow once / Deny", "Approve / Reject".
    if let Some(choices) = extract_slash_approval_choices(line) {
        let reason = match prev.filter(|p| !is_noise_line(p) && p.ends_with('?')) {
            Some(p) => format!("{p} ({line})"),
            None => line.to_owned(),
        };
        return Some(DetectedPrompt { reason, choices });
    }

    // 3. Explicit "Press Enter" / "Hit Return" / "Press any key" prompts.
    let lower = line.to_ascii_lowercase();
    if lower.contains("press enter")
        || lower.contains("press return")
        || lower.contains("hit enter")
        || lower.contains("hit return")
        || lower.contains("press any key")
    {
        return Some(DetectedPrompt {
            reason: line.to_owned(),
            choices: Vec::new(),
        });
    }

    // 4. Explicit interactive approval/confirmation questions ending in `?`.
    if is_explicit_question_prompt(line) {
        return Some(DetectedPrompt {
            reason: line.to_owned(),
            choices: vec!["y".to_owned(), "n".to_owned()],
        });
    }

    None
}

fn extract_bracketed_choices(line: &str) -> Option<(&str, Vec<String>)> {
    let lower = line.to_ascii_lowercase();
    const PATTERNS: &[(&str, &[&str])] = &[
        ("[y/n/a]", &["y", "n", "a"]),
        ("(y/n/a)", &["y", "n", "a"]),
        ("[y/n/q]", &["y", "n", "q"]),
        ("(y/n/q)", &["y", "n", "q"]),
        ("[yes/no]", &["yes", "no"]),
        ("(yes/no)", &["yes", "no"]),
        ("[y/n]", &["y", "n"]),
        ("(y/n)", &["y", "n"]),
    ];

    for &(needle, choices) in PATTERNS {
        if let Some(start) = lower.find(needle) {
            let end = start + needle.len();
            let before_ok = start == 0
                || lower[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '?' | ':' | '-' | '(' | '['));
            let after_ok = end == lower.len()
                || lower[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '?' | ':' | '>' | '.' | ')'));
            if before_ok && after_ok {
                return Some((
                    &line[start..end],
                    choices.iter().map(|s| (*s).to_owned()).collect(),
                ));
            }
        }
    }
    None
}

fn extract_slash_approval_choices(line: &str) -> Option<Vec<String>> {
    if !line.contains('/') || line.contains("://") {
        return None;
    }
    let parts: Vec<&str> = line
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    // Reject file paths or code snippets.
    if parts
        .iter()
        .any(|p| p.len() > 32 || p.contains('\\') || p.contains('.'))
    {
        return None;
    }

    const POSITIVE: &[&str] = &[
        "allow", "approve", "yes", "accept", "confirm", "continue", "proceed",
    ];
    const NEGATIVE: &[&str] = &["deny", "reject", "no", "cancel", "abort", "decline", "skip"];

    let has_pos = parts.iter().any(|p| {
        let low = strip_option_prefix(p).to_ascii_lowercase();
        POSITIVE.iter().any(|kw| starts_with_word(&low, kw))
    });
    let has_neg = parts.iter().any(|p| {
        let low = strip_option_prefix(p).to_ascii_lowercase();
        NEGATIVE.iter().any(|kw| starts_with_word(&low, kw))
    });

    if has_pos && has_neg {
        Some(parts.into_iter().map(str::to_owned).collect())
    } else {
        None
    }
}

fn strip_option_prefix(part: &str) -> &str {
    let trimmed = part.trim();
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((_, tail)) = rest.split_once(']')
    {
        return tail.trim();
    }
    trimmed
}

fn starts_with_word(text: &str, word: &str) -> bool {
    if let Some(rest) = text.strip_prefix(word) {
        rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_alphanumeric())
    } else {
        false
    }
}

fn is_explicit_question_prompt(line: &str) -> bool {
    let stripped_end = line.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '>'));
    if !stripped_end.ends_with('?') {
        return false;
    }
    let cleaned = stripped_end
        .trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, '?' | '>' | '›' | '•' | '*' | '-')
        })
        .to_ascii_lowercase();

    const QUESTION_STARTERS: &[&str] = &[
        "approve",
        "allow",
        "continue",
        "proceed",
        "confirm",
        "overwrite",
        "permit",
        "do you want to ",
        "would you like to ",
        "are you sure",
        "may i ",
        "shall i ",
    ];
    if QUESTION_STARTERS
        .iter()
        .any(|kw| starts_with_word(&cleaned, kw.trim_end()))
    {
        return true;
    }

    const QUESTION_PHRASES: &[&str] = &[
        "do you want to ",
        "would you like to ",
        "want to proceed",
        "want to continue",
        "are you sure",
    ];
    QUESTION_PHRASES
        .iter()
        .any(|phrase| cleaned.contains(phrase))
}

fn detect_numbered_approval_menu(lines: &[&str]) -> Option<DetectedPrompt> {
    if lines.len() < 3 {
        return None;
    }
    // Collect trailing numbered options (`1. ...`, `2. ...`, `[1] ...`).
    let mut option_start = lines.len();
    let mut options: Vec<String> = Vec::new();
    for &line in lines.iter().rev().take(4) {
        if let Some((num, label)) = parse_numbered_option(line) {
            options.push(num);
            let _ = label;
            option_start -= 1;
        } else {
            break;
        }
    }
    if options.len() < 2 || option_start == 0 {
        return None;
    }
    let header = lines[option_start - 1];
    if !is_noise_line(header) && is_explicit_question_prompt(header) {
        options.reverse();
        return Some(DetectedPrompt {
            reason: header.to_owned(),
            choices: options,
        });
    }
    None
}

fn parse_numbered_option(line: &str) -> Option<(String, &str)> {
    let trimmed =
        line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '>' | '›' | '❯' | '•'));
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((num, tail)) = rest.split_once(']')
        && !num.is_empty()
        && num.chars().all(|c| c.is_ascii_digit())
    {
        let label = tail.trim();
        if !label.is_empty() {
            return Some((num.to_owned(), label));
        }
    }
    if let Some((num, tail)) = trimmed.split_once('.')
        && !num.is_empty()
        && num.len() <= 2
        && num.chars().all(|c| c.is_ascii_digit())
    {
        let label = tail.trim();
        if !label.is_empty() {
            return Some((num.to_owned(), label));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_stuck_threshold_handles_default_zero_valid_and_invalid() {
        assert_eq!(
            parse_stuck_threshold(None),
            Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS))
        );
        assert_eq!(
            parse_stuck_threshold(Some("")),
            Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS))
        );
        assert_eq!(
            parse_stuck_threshold(Some("   ")),
            Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS))
        );
        assert_eq!(parse_stuck_threshold(Some("0")), None);
        assert_eq!(parse_stuck_threshold(Some(" 0 ")), None);
        assert_eq!(
            parse_stuck_threshold(Some("1")),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            parse_stuck_threshold(Some("120")),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            parse_stuck_threshold(Some("not-a-number")),
            Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS))
        );
        assert_eq!(
            parse_stuck_threshold(Some("-5")),
            Some(Duration::from_secs(DEFAULT_STUCK_THRESHOLD_SECS))
        );
    }

    #[test]
    fn sweep_interval_clamps_between_200ms_and_2s() {
        assert_eq!(
            sweep_interval_for_threshold(Duration::from_secs(90)),
            Duration::from_secs(2)
        );
        assert_eq!(
            sweep_interval_for_threshold(Duration::from_secs(4)),
            Duration::from_secs(2)
        );
        assert_eq!(
            sweep_interval_for_threshold(Duration::from_secs(1)),
            Duration::from_millis(500)
        );
        assert_eq!(
            sweep_interval_for_threshold(Duration::from_millis(100)),
            Duration::from_millis(200)
        );
    }

    #[test]
    fn normal_build_test_download_and_idle_shell_never_trigger() {
        let negative_cases: &[&[&str]] = &[
            &[],
            &["", "   ", "\t"],
            &[
                "   Compiling wells-protocol v0.1.0",
                "   Compiling wells-core v0.1.0",
            ],
            &["    Finished `dev` profile [unoptimized + debuginfo] target(s) in 3.42s"],
            &["running 12 tests", "test stuck::tests::smoke ... ok"],
            &["Downloading crates ...", "Downloaded tokio v1.40.0"],
            &[
                "npm warn deprecated inflight@1.0.6",
                "added 412 packages in 9s",
            ],
            &["collected 24 items", "24 passed in 4.12s"],
            &["enchang@macbook:~/project $"],
            &["~/wells %"],
            &["main ❯"],
            &["root@box:/var/log#"],
            &["Sleeping for 60 seconds..."],
            &["help: consider using the `?` operator"],
            &["warning: unused variable `approve`"],
            &["error: cannot find value `continue` in this scope"],
            &["src/allow/deny.rs"],
            &["https://example.com/allow/deny"],
            // Earlier prompt superseded by ongoing compilation output must NOT trigger.
            &["Proceed with build? [y/N]", "y", "Compiling foo v0.1.0"],
        ];

        for case in negative_cases {
            let result = detect_interactive_prompt(&lines(case));
            assert_eq!(
                result, None,
                "expected None for normal output {case:?}, got {result:?}"
            );
        }
    }

    #[test]
    fn explicit_interactive_prompts_detect_with_expected_choices() {
        let p = detect_interactive_prompt(&lines(&[
            "Running database check...",
            "Proceed with migration? [y/N]",
            "",
        ]))
        .expect("[y/N] prompt");
        assert_eq!(p.reason, "Proceed with migration? [y/N]");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Continue installation? [Y/n]"]))
            .expect("[Y/n] prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Delete temporary artifacts (y/n)?"]))
            .expect("(y/n) prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Overwrite existing config? (yes/no)"]))
            .expect("(yes/no) prompt");
        assert_eq!(p.choices, vec!["yes", "no"]);

        let p =
            detect_interactive_prompt(&lines(&["Approve tool call?"])).expect("Approve tool call?");
        assert_eq!(p.reason, "Approve tool call?");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Allow bash execution of `rm -rf dist`?"]))
            .expect("Allow prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Do you want to apply this patch?"]))
            .expect("Do you want to prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Continue?"])).expect("Continue? prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Proceed?"])).expect("Proceed? prompt");
        assert_eq!(p.choices, vec!["y", "n"]);

        let p = detect_interactive_prompt(&lines(&["Press Enter to continue"]))
            .expect("Press Enter prompt");
        assert_eq!(p.reason, "Press Enter to continue");
        assert!(p.choices.is_empty());

        let p = detect_interactive_prompt(&lines(&["Allow once / Deny"]))
            .expect("Allow once / Deny prompt");
        assert_eq!(p.choices, vec!["Allow once", "Deny"]);

        // Two-line split: description on previous line, bare `[y/N]` on last line.
        let p = detect_interactive_prompt(&lines(&["Apply production terraform plan?", "[y/N]"]))
            .expect("split [y/N] prompt");
        assert_eq!(p.reason, "Apply production terraform plan? [y/N]");
        assert_eq!(p.choices, vec!["y", "n"]);

        // Numbered approval menu.
        let p = detect_interactive_prompt(&lines(&[
            "Approve running shell command?",
            "1. Allow once",
            "2. Allow always",
            "3. Deny",
        ]))
        .expect("numbered approval menu");
        assert_eq!(p.reason, "Approve running shell command?");
        assert_eq!(p.choices, vec!["1", "2", "3"]);
    }

    #[test]
    fn should_infer_needs_you_enforces_state_running_threshold_and_disabled() {
        let prompt_lines = lines(&["Proceed with migration? [y/N]"]);
        let threshold = Some(Duration::from_secs(90));

        // Disabled (threshold == None, i.e. WELLS_STUCK_SECS=0) -> None.
        assert_eq!(
            should_infer_needs_you(
                true,
                AgentState::Working,
                Duration::from_secs(120),
                None,
                &prompt_lines,
            ),
            None
        );

        // Exited process -> None.
        assert_eq!(
            should_infer_needs_you(
                false,
                AgentState::Working,
                Duration::from_secs(120),
                threshold,
                &prompt_lines,
            ),
            None
        );

        // Non-Working states -> None.
        for state in [
            AgentState::Idle,
            AgentState::Blocked,
            AgentState::Done,
            AgentState::Error,
        ] {
            assert_eq!(
                should_infer_needs_you(
                    true,
                    state,
                    Duration::from_secs(120),
                    threshold,
                    &prompt_lines,
                ),
                None,
                "state {state} must not trigger inferred needs_you"
            );
        }

        // Below threshold -> None.
        assert_eq!(
            should_infer_needs_you(
                true,
                AgentState::Working,
                Duration::from_secs(89),
                threshold,
                &prompt_lines,
            ),
            None
        );

        // Running + Working + age >= threshold + explicit prompt -> Some.
        let detected = should_infer_needs_you(
            true,
            AgentState::Working,
            Duration::from_secs(90),
            threshold,
            &prompt_lines,
        )
        .expect("must infer needs_you at threshold");
        assert_eq!(detected.reason, "Proceed with migration? [y/N]");
        assert_eq!(detected.choices, vec!["y", "n"]);
    }
}

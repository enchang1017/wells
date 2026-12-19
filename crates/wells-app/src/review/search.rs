use super::log::LogCommit;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;
const YEAR: i64 = 365 * DAY;

fn plural(count: i64, unit: &str) -> String {
    if count == 1 {
        format!("1 {unit} ago")
    } else {
        format!("{count} {unit}s ago")
    }
}

/// How long ago `then` was, both in Unix seconds ("just now", "5 minutes ago", "yesterday").
#[must_use]
pub fn relative_time(now: i64, then: i64) -> String {
    let age = now - then;
    match age {
        i64::MIN..0 => "in the future".to_owned(),
        0..MINUTE => "just now".to_owned(),
        MINUTE..HOUR => plural(age / MINUTE, "minute"),
        HOUR..DAY => plural(age / HOUR, "hour"),
        DAY..172_800 => "yesterday".to_owned(),
        172_800..WEEK => plural(age / DAY, "day"),
        WEEK..MONTH => plural(age / WEEK, "week"),
        MONTH..YEAR => plural(age / MONTH, "month"),
        _ => plural(age / YEAR, "year"),
    }
}

fn matches(commit: &LogCommit, needle: &str) -> bool {
    commit.sha.starts_with(needle)
        || commit.subject.to_lowercase().contains(needle)
        || commit.author.to_lowercase().contains(needle)
}

/// Indices of the commits whose message, author or sha prefix match `query` (any case).
#[must_use]
pub fn search_commits(commits: &[LogCommit], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    commits
        .iter()
        .enumerate()
        .filter(|(_, c)| matches(c, &needle))
        .map(|(index, _)| index)
        .collect()
}

/// The next (or previous) match after `current`, wrapping around.
#[must_use]
pub fn step_match(found: &[usize], current: Option<usize>, forward: bool) -> Option<usize> {
    let first = *found.first()?;
    let last = *found.last()?;
    let Some(at) = current else {
        return Some(if forward { first } else { last });
    };
    if forward {
        Some(found.iter().copied().find(|i| *i > at).unwrap_or(first))
    } else {
        Some(
            found
                .iter()
                .rev()
                .copied()
                .find(|i| *i < at)
                .unwrap_or(last),
        )
    }
}

use std::path::Path;

use super::run::{ReviewOptions, git_query};
use super::status::{Change, ChangeKind};

pub const LOG_PAGE: usize = 300;
pub const LOG_MAX: usize = 3000;
pub const GRAPH_MAX_LANES: usize = 8;
const FIELD: char = '\u{1f}';
const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogCommit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub time: i64,
    pub refs: String,
    pub subject: String,
}

impl LogCommit {
    #[must_use]
    pub fn short(&self) -> &str {
        self.sha.get(..7).unwrap_or(&self.sha)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogPage {
    pub commits: Vec<LogCommit>,
    pub more: bool,
}

fn parse_commit(line: &str) -> Option<LogCommit> {
    let fields: Vec<&str> = line.splitn(6, FIELD).collect();
    let [sha, parents, author, time, refs, subject] = fields.as_slice() else {
        return None;
    };
    (sha.len() >= 7).then(|| LogCommit {
        sha: (*sha).to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        author: (*author).to_owned(),
        time: time.trim().parse().unwrap_or(0),
        refs: (*refs).to_owned(),
        subject: (*subject).to_owned(),
    })
}

#[must_use]
pub fn parse_log(raw: &str) -> Vec<LogCommit> {
    raw.lines().filter_map(parse_commit).collect()
}

fn lane_of(lanes: &mut Vec<Option<String>>, sha: &str) -> usize {
    if let Some(index) = lanes.iter().position(|l| l.as_deref() == Some(sha)) {
        return index;
    }
    if let Some(free) = lanes.iter().position(Option::is_none) {
        return free;
    }
    lanes.push(None);
    lanes.len() - 1
}

fn draw_row(lanes: &[Option<String>], column: usize, sha: &str, merge: bool) -> String {
    let mut cells: Vec<&str> = Vec::new();
    for (index, lane) in lanes.iter().enumerate().take(GRAPH_MAX_LANES) {
        cells.push(match lane.as_deref() {
            _ if index == column && merge => "◆",
            _ if index == column => "●",
            Some(other) if other == sha => "╯",
            Some(_) => "│",
            None => " ",
        });
    }
    if column >= GRAPH_MAX_LANES {
        cells.push("●");
    } else if lanes.len() > GRAPH_MAX_LANES {
        cells.push("…");
    }
    cells.join(" ").trim_end().to_owned()
}

fn advance(lanes: &mut Vec<Option<String>>, column: usize, commit: &LogCommit) {
    for lane in lanes.iter_mut() {
        if lane.as_deref() == Some(commit.sha.as_str()) {
            *lane = None;
        }
    }
    lanes[column] = commit.parents.first().cloned();
    for parent in commit.parents.iter().skip(1) {
        if lanes.iter().any(|l| l.as_deref() == Some(parent.as_str())) {
            continue;
        }
        match lanes.iter().position(Option::is_none) {
            Some(free) => lanes[free] = Some(parent.clone()),
            None => lanes.push(Some(parent.clone())),
        }
    }
    while lanes.last().is_some_and(Option::is_none) {
        lanes.pop();
    }
}

/// One text row of lane glyphs per commit (`●` commit, `◆` merge, `│` pass-through,
/// `╯` a lane joining this commit), at most [`GRAPH_MAX_LANES`] lanes wide.
#[must_use]
pub fn graph_rows(commits: &[LogCommit]) -> Vec<String> {
    let mut lanes: Vec<Option<String>> = Vec::new();
    commits
        .iter()
        .map(|commit| {
            let column = lane_of(&mut lanes, &commit.sha);
            let row = draw_row(&lanes, column, &commit.sha, commit.parents.len() > 1);
            advance(&mut lanes, column, commit);
            row
        })
        .collect()
}

/// Up to `limit` commits reachable from `HEAD` in topological order. Blocking.
pub fn load_log(root: &Path, limit: usize, options: &ReviewOptions) -> Result<LogPage, String> {
    let limit = limit.clamp(1, LOG_MAX);
    let count = format!("-n{}", limit + 1);
    let args = [
        "log",
        "--topo-order",
        "--no-color",
        LOG_FORMAT,
        &count,
        "HEAD",
        "--",
    ];
    let out = match git_query(root, &args, options, 8 * 1024 * 1024) {
        Ok(out) => out,
        Err(err) if err.contains("does not have any commits") || err.contains("bad revision") => {
            return Ok(LogPage::default());
        }
        Err(err) => return Err(err),
    };
    let mut commits = parse_log(&out.stdout_text());
    let more = commits.len() > limit;
    commits.truncate(limit);
    Ok(LogPage { commits, more })
}

/// Parses `--name-status -z` output.
#[must_use]
pub fn parse_name_status_z(raw: &[u8]) -> Vec<Change> {
    let text = String::from_utf8_lossy(raw);
    let mut tokens = text.split('\0').filter(|t| !t.is_empty());
    let mut changes = Vec::new();
    while let Some(code) = tokens.next() {
        let kind = code
            .bytes()
            .next()
            .and_then(ChangeKind::from_code)
            .unwrap_or(ChangeKind::Modified);
        let first = tokens.next();
        let renamed = matches!(kind, ChangeKind::Renamed | ChangeKind::Copied);
        let (orig, path) = if renamed {
            (first, tokens.next())
        } else {
            (None, first)
        };
        if let Some(path) = path {
            changes.push(Change {
                path: path.to_owned(),
                orig_path: orig.map(str::to_owned),
                kind,
            });
        }
    }
    changes
}

/// Files changed by `sha` (against its first parent). Blocking.
pub fn load_commit_files(
    root: &Path,
    sha: &str,
    options: &ReviewOptions,
) -> Result<Vec<Change>, String> {
    let args = [
        "show",
        "--format=",
        "--name-status",
        "-z",
        "--diff-merges=first-parent",
        "--no-renames",
        sha,
        "--",
    ];
    let out = git_query(root, &args, options, 2 * 1024 * 1024)?;
    Ok(parse_name_status_z(&out.stdout))
}

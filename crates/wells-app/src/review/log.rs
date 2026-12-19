use std::path::Path;

use super::run::{ReviewOptions, git_query};
use super::status::{Change, ChangeKind};

pub const LOG_PAGE: usize = 1000;
pub const LOG_MAX: usize = 50_000;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogScope {
    #[default]
    All,
    Current,
}

impl LogScope {
    #[must_use]
    pub const fn revisions(self) -> &'static [&'static str] {
        match self {
            Self::All => &["--branches", "--remotes", "--tags", "HEAD"],
            Self::Current => &["HEAD"],
        }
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

/// Up to `limit` commits of `scope` (every branch, remote and tag, or `HEAD` only) in
/// topological order, decorated with full ref names. Blocking.
pub fn load_log(
    root: &Path,
    limit: usize,
    scope: LogScope,
    options: &ReviewOptions,
) -> Result<LogPage, String> {
    let limit = limit.clamp(1, LOG_MAX);
    let count = format!("-n{}", limit + 1);
    let mut args = vec![
        "log",
        "--topo-order",
        "--no-color",
        "--decorate=full",
        LOG_FORMAT,
        &count,
    ];
    args.extend(scope.revisions());
    args.push("--");
    let out = match git_query(root, &args, options, 64 * 1024 * 1024) {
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

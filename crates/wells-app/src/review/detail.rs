use std::path::Path;

use super::log::parse_name_status_z;
use super::run::{ReviewOptions, git_query};
use super::status::Change;

const FIELD: char = '\u{1f}';
const DETAIL_FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%ad%x1f%B";
const DATE_FORMAT: &str = "--date=format-local:%Y-%m-%d %H:%M";
const FILES_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
    pub change: Change,
    pub added: Option<usize>,
    pub removed: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitDetail {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub date: String,
    pub message: String,
    pub files: Vec<FileStat>,
}

/// Parses `--numstat -z --no-renames` records (`added<TAB>removed<TAB>path`, `-` for binary).
#[must_use]
pub fn parse_numstat_z(raw: &[u8]) -> Vec<(String, Option<usize>, Option<usize>)> {
    String::from_utf8_lossy(raw)
        .split('\0')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(3, '\t');
            let added = fields.next()?.parse().ok();
            let removed = fields.next()?.parse().ok();
            let path = fields.next().filter(|p| !p.is_empty())?;
            Some((path.to_owned(), added, removed))
        })
        .collect()
}

/// Joins name-status changes with their numstat line counts.
#[must_use]
pub fn merge_stats(
    changes: Vec<Change>,
    stats: &[(String, Option<usize>, Option<usize>)],
) -> Vec<FileStat> {
    changes
        .into_iter()
        .map(|change| {
            let found = stats.iter().find(|(path, ..)| *path == change.path);
            FileStat {
                added: found.and_then(|s| s.1),
                removed: found.and_then(|s| s.2),
                change,
            }
        })
        .collect()
}

fn parse_header(raw: &str) -> Option<CommitDetail> {
    let fields: Vec<&str> = raw.splitn(6, FIELD).collect();
    let [sha, parents, author, email, date, message] = fields.as_slice() else {
        return None;
    };
    Some(CommitDetail {
        sha: sha.trim().to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        author: (*author).to_owned(),
        email: (*email).to_owned(),
        date: (*date).to_owned(),
        message: message.trim_end().to_owned(),
        files: Vec::new(),
    })
}

fn diff_files(
    root: &Path,
    base: &[&str],
    options: &ReviewOptions,
) -> Result<Vec<FileStat>, String> {
    let mut names = base.to_vec();
    names.extend(["--name-status", "-z", "--no-renames", "--"]);
    let changes = parse_name_status_z(&git_query(root, &names, options, FILES_MAX_BYTES)?.stdout);
    let mut counts = base.to_vec();
    counts.extend(["--numstat", "-z", "--no-renames", "--"]);
    let stats = git_query(root, &counts, options, FILES_MAX_BYTES)
        .map(|out| parse_numstat_z(&out.stdout))
        .unwrap_or_default();
    Ok(merge_stats(changes, &stats))
}

/// Author, date, full message, parents and changed files (against the first parent). Blocking.
pub fn load_commit_detail(
    root: &Path,
    sha: &str,
    options: &ReviewOptions,
) -> Result<CommitDetail, String> {
    let args = [
        "show",
        "-s",
        "--no-color",
        DETAIL_FORMAT,
        DATE_FORMAT,
        sha,
        "--",
    ];
    let out = git_query(root, &args, options, 512 * 1024)?;
    let mut detail =
        parse_header(&out.stdout_text()).ok_or_else(|| format!("cannot read commit {sha}"))?;
    let base = ["show", "--format=", "--diff-merges=first-parent", sha];
    detail.files = diff_files(root, &base, options)?;
    Ok(detail)
}

/// Files that differ between `base` and `head` since they forked (`base...head`). Blocking.
pub fn load_compare_files(
    root: &Path,
    range: &str,
    options: &ReviewOptions,
) -> Result<Vec<FileStat>, String> {
    diff_files(root, &["diff", "--no-color", range], options)
}

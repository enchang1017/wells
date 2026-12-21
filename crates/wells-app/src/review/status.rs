use std::path::Path;

use super::branch::{BranchStatus, parse_porcelain_v2};
use super::run::{ReviewOptions, git_query};

pub const STATUS_MAX_FILES: usize = 2000;
const STATUS_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    #[must_use]
    pub const fn letter(self) -> char {
        match self {
            Self::Modified => 'M',
            Self::Added => 'A',
            Self::Deleted => 'D',
            Self::Renamed => 'R',
            Self::Copied => 'C',
            Self::TypeChanged => 'T',
            Self::Untracked => 'U',
            Self::Conflicted => '!',
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            b'M' => Self::Modified,
            b'A' => Self::Added,
            b'D' => Self::Deleted,
            b'R' => Self::Renamed,
            b'C' => Self::Copied,
            b'T' => Self::TypeChanged,
            b'U' => Self::Conflicted,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub orig_path: Option<String>,
    pub kind: ChangeKind,
}

impl Change {
    #[must_use]
    pub fn new(kind: ChangeKind, path: &str) -> Self {
        Self {
            path: path.to_owned(),
            orig_path: None,
            kind,
        }
    }

    #[must_use]
    pub fn label(&self) -> String {
        match &self.orig_path {
            Some(orig) => format!("{orig} → {}", self.path),
            None => self.path.clone(),
        }
    }

    #[must_use]
    pub fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.orig_path.iter().cloned().collect();
        paths.push(self.path.clone());
        paths
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingStatus {
    pub branch: BranchStatus,
    pub staged: Vec<Change>,
    pub unstaged: Vec<Change>,
    pub conflicted: Vec<Change>,
    pub total: usize,
    pub complete: bool,
}

impl WorkingStatus {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.total == 0
    }

    #[must_use]
    pub fn hidden(&self) -> usize {
        let shown = self.staged.len() + self.unstaged.len() + self.conflicted.len();
        self.total.saturating_sub(shown)
    }

    fn shown(&self) -> usize {
        self.staged.len() + self.unstaged.len() + self.conflicted.len()
    }

    fn push(&mut self, list: fn(&mut Self) -> &mut Vec<Change>, change: Change, max: usize) {
        if self.shown() < max {
            list(self).push(change);
        }
    }
}

fn xy(code: &str) -> (u8, u8) {
    let bytes = code.as_bytes();
    (
        bytes.first().copied().unwrap_or(b'.'),
        bytes.get(1).copied().unwrap_or(b'.'),
    )
}

fn add_ordinary(
    status: &mut WorkingStatus,
    code: &str,
    path: &str,
    orig: Option<&str>,
    max: usize,
) {
    let (x, y) = xy(code);
    status.total += 1;
    if let Some(kind) = ChangeKind::from_code(x) {
        let change = Change {
            path: path.to_owned(),
            orig_path: orig.map(str::to_owned),
            kind,
        };
        status.push(|s| &mut s.staged, change, max);
    }
    if let Some(kind) = ChangeKind::from_code(y) {
        status.push(|s| &mut s.unstaged, Change::new(kind, path), max);
    }
}

fn add_record<'a>(
    status: &mut WorkingStatus,
    record: &'a str,
    rest: &mut impl Iterator<Item = &'a str>,
    max: usize,
) {
    let mut kind = record.splitn(2, ' ');
    match (kind.next(), kind.next()) {
        (Some("1"), Some(tail)) => {
            let fields: Vec<&str> = tail.splitn(8, ' ').collect();
            if let [code, .., path] = fields.as_slice() {
                add_ordinary(status, code, path, None, max);
            }
        }
        (Some("2"), Some(tail)) => {
            let fields: Vec<&str> = tail.splitn(9, ' ').collect();
            let orig = rest.next();
            if let [code, .., path] = fields.as_slice() {
                add_ordinary(status, code, path, orig, max);
            }
        }
        (Some("u"), Some(tail)) => {
            if let Some(path) = tail.splitn(10, ' ').nth(9) {
                status.total += 1;
                status.push(
                    |s| &mut s.conflicted,
                    Change::new(ChangeKind::Conflicted, path),
                    max,
                );
            }
        }
        (Some("?"), Some(path)) => {
            status.total += 1;
            status.push(
                |s| &mut s.unstaged,
                Change::new(ChangeKind::Untracked, path),
                max,
            );
        }
        _ => {}
    }
}

/// Parses `git status --porcelain=v2 -z --branch` into staged, unstaged and conflicted lists.
#[must_use]
pub fn parse_status_v2_z(raw: &[u8], max_files: usize, complete: bool) -> WorkingStatus {
    let text = String::from_utf8_lossy(raw);
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    let mut headers = String::new();
    let mut status = WorkingStatus {
        complete,
        ..WorkingStatus::default()
    };
    while let Some(record) = records.next() {
        if record.starts_with("# ") {
            headers.push_str(record);
            headers.push('\n');
            continue;
        }
        add_record(&mut status, record, &mut records, max_files);
    }
    status.branch = parse_porcelain_v2(&headers);
    status.branch.dirty = status.total > 0;
    status
}

/// `git rev-parse --show-toplevel` for `dir`. Blocking.
pub fn repo_root(dir: &Path, options: &ReviewOptions) -> Result<String, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let out = git_query(dir, &["rev-parse", "--show-toplevel"], options, 64 * 1024)?;
    let root = out.stdout_text().trim().to_owned();
    if root.is_empty() {
        return Err(format!("{} is not inside a work tree", dir.display()));
    }
    Ok(root)
}

/// True when a [`repo_root`] error means the folder is not inside a git work tree (git runs
/// with `LC_ALL=C`, so its message is stable).
#[must_use]
pub fn is_not_a_repo_error(err: &str) -> bool {
    err.contains("not a git repository") || err.ends_with("is not inside a work tree")
}

/// Reads the staged/unstaged split of the work tree at `root`. Blocking.
pub fn load_status(root: &Path, options: &ReviewOptions) -> Result<WorkingStatus, String> {
    let args = [
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ];
    let out = git_query(root, &args, options, STATUS_MAX_BYTES)?;
    Ok(parse_status_v2_z(
        &out.stdout,
        STATUS_MAX_FILES,
        !out.overflow,
    ))
}

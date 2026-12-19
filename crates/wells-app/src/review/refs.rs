use std::path::Path;

use super::run::{ReviewOptions, git_query};

pub const TAG_LIST_MAX: usize = 1000;
const FIELD: char = '\u{1f}';

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefKind {
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefPill {
    pub kind: RefKind,
    pub name: String,
    pub current: bool,
}

impl RefPill {
    fn new(kind: RefKind, name: &str, current: bool) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            current,
        }
    }
}

fn parse_one(part: &str) -> Option<RefPill> {
    let part = part.trim();
    if part == "HEAD" {
        return Some(RefPill::new(RefKind::Head, "HEAD", true));
    }
    if let Some(branch) = part.strip_prefix("HEAD -> ") {
        let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
        return Some(RefPill::new(RefKind::Local, name, true));
    }
    if let Some(tag) = part.strip_prefix("tag: ") {
        let name = tag.strip_prefix("refs/tags/").unwrap_or(tag);
        return Some(RefPill::new(RefKind::Tag, name, false));
    }
    if let Some(name) = part.strip_prefix("refs/heads/") {
        return Some(RefPill::new(RefKind::Local, name, false));
    }
    let remote = part.strip_prefix("refs/remotes/")?;
    (!remote.ends_with("/HEAD")).then(|| RefPill::new(RefKind::Remote, remote, false))
}

/// Parses a `%D` decoration printed with `--decorate=full`: the checked-out branch first, then
/// local branches, remote branches and tags. `origin/HEAD` and `refs/stash` are skipped.
#[must_use]
pub fn parse_decorations(raw: &str) -> Vec<RefPill> {
    let mut pills: Vec<RefPill> = raw
        .split(", ")
        .filter(|p| !p.trim().is_empty())
        .filter_map(parse_one)
        .collect();
    pills.sort_by_key(|p| (!p.current, p.kind));
    pills
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRef {
    pub name: String,
    pub sha: String,
}

fn parse_tag(line: &str) -> Option<TagRef> {
    let mut fields = line.split(FIELD);
    let name = fields.next()?.trim();
    let object = fields.next()?.trim();
    let peeled = fields.next().map(str::trim).unwrap_or_default();
    let sha = if peeled.is_empty() { object } else { peeled };
    (!name.is_empty() && !sha.is_empty()).then(|| TagRef {
        name: name.to_owned(),
        sha: sha.to_owned(),
    })
}

/// Parses `for-each-ref refs/tags` output (`name`, object, peeled object).
#[must_use]
pub fn parse_tags(raw: &str) -> Vec<TagRef> {
    raw.lines()
        .filter_map(parse_tag)
        .take(TAG_LIST_MAX)
        .collect()
}

/// Tags with the commit each points at, newest first. Blocking.
pub fn load_tags(root: &Path, options: &ReviewOptions) -> Result<Vec<TagRef>, String> {
    let args = [
        "for-each-ref",
        "--sort=-creatordate",
        "--format=%(refname:short)%1f%(objectname)%1f%(*objectname)",
        "refs/tags",
    ];
    let out = git_query(root, &args, options, 1024 * 1024)?;
    Ok(parse_tags(&out.stdout_text()))
}

/// Splits `origin/feat/x` into the remote and branch using the known remote names.
#[must_use]
pub fn split_remote_ref<'a>(name: &'a str, remotes: &[String]) -> Option<(&'a str, &'a str)> {
    remotes
        .iter()
        .filter_map(|remote| {
            let rest = name.strip_prefix(remote.as_str())?.strip_prefix('/')?;
            (!rest.is_empty()).then(|| (&name[..remote.len()], rest))
        })
        .max_by_key(|(remote, _)| remote.len())
}

/// Ahead/behind counts from `%(upstream:track,nobracket)` (`ahead 2, behind 1`, `gone`).
#[must_use]
pub fn parse_track(track: &str) -> (u32, u32) {
    let count = |word: &str| {
        track
            .split(',')
            .filter_map(|part| part.trim().strip_prefix(word))
            .find_map(|n| n.trim().parse().ok())
            .unwrap_or(0)
    };
    (count("ahead"), count("behind"))
}

use std::path::Path;

use super::run::{ReviewOptions, git_query};

pub const STASH_LIST_MAX: usize = 200;
const FIELD: char = '\u{1f}';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashVerb {
    Apply,
    Pop,
    Drop,
}

impl StashVerb {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Pop => "pop",
            Self::Drop => "drop",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    pub index: usize,
    pub name: String,
    pub message: String,
}

fn parse_entry(line: &str) -> Option<StashEntry> {
    let (name, message) = line.split_once(FIELD)?;
    let index = name
        .strip_prefix("stash@{")?
        .strip_suffix('}')?
        .parse()
        .ok()?;
    Some(StashEntry {
        index,
        name: name.to_owned(),
        message: message.to_owned(),
    })
}

#[must_use]
pub fn parse_stash_list(raw: &str) -> Vec<StashEntry> {
    raw.lines()
        .filter_map(parse_entry)
        .take(STASH_LIST_MAX)
        .collect()
}

/// Lists stashes, newest first. Blocking.
pub fn load_stashes(root: &Path, options: &ReviewOptions) -> Result<Vec<StashEntry>, String> {
    let out = git_query(
        root,
        &["stash", "list", "--format=%gd%x1f%gs"],
        options,
        512 * 1024,
    )?;
    Ok(parse_stash_list(&out.stdout_text()))
}

/// `git stash push`, untracked files included, with an optional message.
#[must_use]
pub fn stash_push_args(message: &str) -> Vec<String> {
    let mut args = ["stash", "push", "--include-untracked"]
        .map(str::to_owned)
        .to_vec();
    let message = message.trim();
    if !message.is_empty() {
        args.extend(["-m".to_owned(), message.to_owned()]);
    }
    args
}

#[must_use]
pub fn stash_args(verb: StashVerb, index: usize) -> Vec<String> {
    vec![
        "stash".to_owned(),
        verb.as_str().to_owned(),
        format!("stash@{{{index}}}"),
    ]
}

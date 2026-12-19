use std::path::Path;

use super::run::{ReviewOptions, git_query};

const WORKTREE_MAX_BYTES: usize = 256 * 1024;
pub const WORKTREE_MAX: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Worktree {
    pub path: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

impl Worktree {
    #[must_use]
    pub fn branch_label(&self) -> String {
        match &self.branch {
            Some(branch) => branch.clone(),
            None if self.bare => "(bare)".to_owned(),
            None => "(detached)".to_owned(),
        }
    }
}

/// Parses `git worktree list --porcelain`, keeping at most [`WORKTREE_MAX`] entries.
#[must_use]
pub fn parse_worktree_list(raw: &str) -> Vec<Worktree> {
    let mut list: Vec<Worktree> = Vec::new();
    for line in raw.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            list.push(Worktree {
                path: value.to_owned(),
                ..Worktree::default()
            });
            continue;
        }
        let Some(current) = list.last_mut() else {
            continue;
        };
        match key {
            "branch" => {
                let name = value.strip_prefix("refs/heads/").unwrap_or(value);
                current.branch = Some(name.to_owned());
            }
            "detached" => current.detached = true,
            "bare" => current.bare = true,
            "locked" => current.locked = true,
            "prunable" => current.prunable = true,
            _ => {}
        }
    }
    list.truncate(WORKTREE_MAX);
    list
}

/// Lists the worktrees of the repository containing `dir`. Blocking.
pub fn load_worktrees(dir: &Path, options: &ReviewOptions) -> Result<Vec<Worktree>, String> {
    let captured = git_query(
        dir,
        &["worktree", "list", "--porcelain"],
        options,
        WORKTREE_MAX_BYTES,
    )?;
    Ok(parse_worktree_list(&captured.stdout_text()))
}

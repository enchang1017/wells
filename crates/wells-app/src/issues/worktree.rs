use std::path::{Path, PathBuf};

use crate::review::{ReviewOptions, git_query, load_worktrees};

pub const WORKTREES_DIR: &str = ".worktrees";
const SMALL: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub created: bool,
}

fn top_level(dir: &Path, options: &ReviewOptions) -> Result<PathBuf, String> {
    let top = git_query(dir, &["rev-parse", "--show-toplevel"], options, SMALL)
        .map_err(|err| format!("{} is not a git repository: {err}", dir.display()))?;
    Ok(PathBuf::from(top.stdout_text().trim()))
}

fn exclude_worktrees(top: &Path, options: &ReviewOptions) -> Result<(), String> {
    let common = git_query(
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        options,
        SMALL,
    )?;
    let info = PathBuf::from(common.stdout_text().trim()).join("info");
    let exclude = info.join("exclude");
    let current = std::fs::read_to_string(&exclude).unwrap_or_default();
    let entry = format!("/{WORKTREES_DIR}/");
    if current.lines().any(|line| line.trim() == entry) {
        return Ok(());
    }
    std::fs::create_dir_all(&info)
        .map_err(|err| format!("cannot update {}: {err}", info.display()))?;
    let separator = if current.is_empty() || current.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(&exclude, format!("{current}{separator}{entry}\n"))
        .map_err(|err| format!("cannot update {}: {err}", exclude.display()))
}

fn existing_worktree(top: &Path, branch: &str, options: &ReviewOptions) -> Option<PathBuf> {
    load_worktrees(top, options)
        .ok()?
        .into_iter()
        .find(|tree| tree.branch.as_deref() == Some(branch))
        .map(|tree| PathBuf::from(tree.path))
}

fn add_worktree(
    top: &Path,
    path: &Path,
    branch: &str,
    options: &ReviewOptions,
) -> Result<(), String> {
    let path_arg = path.display().to_string();
    let known = format!("refs/heads/{branch}");
    let exists = git_query(
        top,
        &["show-ref", "--verify", "--quiet", &known],
        options,
        SMALL,
    )
    .is_ok();
    let args: Vec<&str> = if exists {
        vec!["worktree", "add", "--quiet", &path_arg, branch]
    } else {
        vec!["worktree", "add", "--quiet", "-b", branch, &path_arg]
    };
    git_query(top, &args, options, SMALL)
        .map(|_| ())
        .map_err(|err| format!("git worktree add failed: {err}"))
}

pub fn ensure_issue_worktree(
    dir: &Path,
    branch: &str,
    options: &ReviewOptions,
) -> Result<IssueWorktree, String> {
    git_query(
        dir,
        &["check-ref-format", "--branch", branch],
        options,
        SMALL,
    )
    .map_err(|_| format!("{branch:?} is not a valid branch name"))?;
    let top = top_level(dir, options)?;
    if let Some(path) = existing_worktree(&top, branch, options) {
        return Ok(IssueWorktree {
            path,
            branch: branch.to_owned(),
            created: false,
        });
    }
    git_query(
        &top,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        options,
        SMALL,
    )
    .map_err(|_| {
        format!(
            "{} has no commits yet: commit once before starting work",
            top.display()
        )
    })?;
    let path = top.join(WORKTREES_DIR).join(branch);
    if path.exists() {
        return Err(format!(
            "{} already exists and is not a worktree of {branch}",
            path.display()
        ));
    }
    exclude_worktrees(&top, options)?;
    add_worktree(&top, &path, branch, options)?;
    Ok(IssueWorktree {
        path,
        branch: branch.to_owned(),
        created: true,
    })
}

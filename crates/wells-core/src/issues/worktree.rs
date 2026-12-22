use std::path::{Path, PathBuf};

use super::git::{GitRun, parse_worktree_branches};

pub const WORKTREES_DIR: &str = ".worktrees";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub created: bool,
}

fn top_level(dir: &Path, git: &impl GitRun) -> Result<PathBuf, String> {
    let top = git
        .git(dir, &["rev-parse", "--show-toplevel"])
        .map_err(|err| format!("{} is not a git repository: {err}", dir.display()))?;
    Ok(PathBuf::from(top.trim()))
}

fn exclude_worktrees(top: &Path, git: &impl GitRun) -> Result<(), String> {
    let common = git.git(
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let info = PathBuf::from(common.trim()).join("info");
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

fn existing_worktree(top: &Path, branch: &str, git: &impl GitRun) -> Option<PathBuf> {
    let listing = git.git(top, &["worktree", "list", "--porcelain"]).ok()?;
    parse_worktree_branches(&listing)
        .into_iter()
        .find(|(_, b)| b.as_deref() == Some(branch))
        .map(|(path, _)| path)
}

fn add_worktree(top: &Path, path: &Path, branch: &str, git: &impl GitRun) -> Result<(), String> {
    let path_arg = path.display().to_string();
    let known = format!("refs/heads/{branch}");
    let exists = git
        .git(top, &["show-ref", "--verify", "--quiet", &known])
        .is_ok();
    let args: Vec<&str> = if exists {
        vec!["worktree", "add", "--quiet", &path_arg, branch]
    } else {
        vec!["worktree", "add", "--quiet", "-b", branch, &path_arg]
    };
    git.git(top, &args)
        .map(|_| ())
        .map_err(|err| format!("git worktree add failed: {err}"))
}

pub fn ensure_issue_worktree(
    dir: &Path,
    branch: &str,
    git: &impl GitRun,
) -> Result<IssueWorktree, String> {
    ensure_named_worktree(dir, branch, branch, git)
}

pub fn ensure_named_worktree(
    dir: &Path,
    folder: &str,
    branch: &str,
    git: &impl GitRun,
) -> Result<IssueWorktree, String> {
    git.git(dir, &["check-ref-format", "--branch", branch])
        .map_err(|_| format!("{branch:?} is not a valid branch name"))?;
    let top = top_level(dir, git)?;
    if let Some(path) = existing_worktree(&top, branch, git) {
        return Ok(IssueWorktree {
            path,
            branch: branch.to_owned(),
            created: false,
        });
    }
    git.git(&top, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .map_err(|_| {
            format!(
                "{} has no commits yet: commit once before starting work",
                top.display()
            )
        })?;
    let path = worktree_path(&top, folder)?;
    if path.exists() {
        return Err(format!(
            "{} already exists and is not a worktree of {branch}",
            path.display()
        ));
    }
    exclude_worktrees(&top, git)?;
    add_worktree(&top, &path, branch, git)?;
    Ok(IssueWorktree {
        path,
        branch: branch.to_owned(),
        created: true,
    })
}

fn worktree_path(top: &Path, folder: &str) -> Result<PathBuf, String> {
    let safe = !folder.is_empty()
        && !folder.starts_with('.')
        && !folder.contains("..")
        && Path::new(folder).components().count() == 1;
    if !safe {
        return Err(format!("{folder:?} is not a valid worktree folder name"));
    }
    Ok(top.join(WORKTREES_DIR).join(folder))
}

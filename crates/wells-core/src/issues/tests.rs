use std::cell::RefCell;
use std::path::{Path, PathBuf};

use super::*;
use crate::statefile::test_support::TempDir;

struct FakeGit {
    top: PathBuf,
    worktrees: String,
    calls: RefCell<Vec<String>>,
}

impl GitRun for FakeGit {
    fn git(&self, _dir: &Path, args: &[&str]) -> Result<String, String> {
        self.calls.borrow_mut().push(args.join(" "));
        match args {
            ["check-ref-format", "--branch", branch] if branch.contains(' ') => Err("bad".into()),
            ["rev-parse", "--show-toplevel"] => Ok(format!("{}\n", self.top.display())),
            ["rev-parse", "--path-format=absolute", "--git-common-dir"] => {
                Ok(format!("{}\n", self.top.join(".git").display()))
            }
            ["worktree", "list", "--porcelain"] => Ok(self.worktrees.clone()),
            ["show-ref", ..] => Err("missing".into()),
            _ => Ok(String::new()),
        }
    }
}

fn fake(dir: &TempDir, worktrees: &str) -> FakeGit {
    FakeGit {
        top: dir.path().to_path_buf(),
        worktrees: worktrees.to_owned(),
        calls: RefCell::new(Vec::new()),
    }
}

#[test]
fn porcelain_listing_yields_paths_and_short_branch_names() {
    let listing = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/.worktrees/x\nHEAD def\ndetached\n\n";
    assert_eq!(
        parse_worktree_branches(listing),
        vec![
            (PathBuf::from("/r"), Some("main".to_owned())),
            (PathBuf::from("/r/.worktrees/x"), None),
        ]
    );
    assert!(parse_worktree_branches("").is_empty());
}

#[test]
fn existing_branch_worktree_is_reused_without_git_writes() {
    let dir = TempDir::new("issues-reuse");
    let listing = "worktree /elsewhere/AB-1\nbranch refs/heads/AB-1-fix\n\n";
    let git = fake(&dir, listing);
    let tree = ensure_issue_worktree(dir.path(), "AB-1-fix", &git).expect("reuse");
    assert!(!tree.created);
    assert_eq!(tree.path, PathBuf::from("/elsewhere/AB-1"));
    assert!(
        !git.calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("worktree add"))
    );
}

#[test]
fn named_worktree_uses_folder_and_branch_and_excludes_worktrees() {
    let dir = TempDir::new("issues-named");
    std::fs::create_dir_all(dir.path().join(".git")).expect("git dir");
    let git = fake(&dir, "");
    let tree = ensure_named_worktree(dir.path(), "wells-t1", "wells/t1/team", &git).expect("add");
    assert!(tree.created);
    assert_eq!(tree.path, dir.path().join(".worktrees/wells-t1"));
    let calls = git.calls.borrow();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("worktree add --quiet -b wells/t1/team")),
        "{calls:?}"
    );
    let exclude = std::fs::read_to_string(dir.path().join(".git/info/exclude")).expect("exclude");
    assert_eq!(exclude, "/.worktrees/\n");
}

#[test]
fn unsafe_folder_names_and_bad_branches_fail_before_any_add() {
    let dir = TempDir::new("issues-unsafe");
    let git = fake(&dir, "");
    for folder in ["", "../x", "a/b", ".hidden"] {
        let err = ensure_named_worktree(dir.path(), folder, "ok", &git).expect_err(folder);
        assert!(err.contains("not a valid worktree folder"), "{err}");
    }
    let err = ensure_issue_worktree(dir.path(), "has space", &git).expect_err("branch");
    assert!(err.contains("not a valid branch name"), "{err}");
    assert!(
        !git.calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("worktree add"))
    );
}

#[test]
fn existing_non_worktree_folder_is_refused() {
    let dir = TempDir::new("issues-exists");
    std::fs::create_dir_all(dir.path().join(".worktrees/AB-2")).expect("folder");
    let git = fake(&dir, "");
    let err = ensure_issue_worktree(dir.path(), "AB-2", &git).expect_err("exists");
    assert!(err.contains("already exists"), "{err}");
}

use std::path::Path;

use super::run::{ReviewOptions, git_query};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InProgress {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceVerb {
    Continue,
    Abort,
    Skip,
}

impl SequenceVerb {
    #[must_use]
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Continue => "--continue",
            Self::Abort => "--abort",
            Self::Skip => "--skip",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Continue => "Continue",
            Self::Abort => "Abort",
            Self::Skip => "Skip",
        }
    }
}

impl InProgress {
    #[must_use]
    pub const fn command(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
        }
    }

    #[must_use]
    pub const fn can_skip(self) -> bool {
        !matches!(self, Self::Merge)
    }

    /// `ours` and `theirs` swap meaning during a rebase.
    #[must_use]
    pub const fn sides(self) -> (&'static str, &'static str) {
        match self {
            Self::Rebase => ("the branch being rebased onto", "your commit"),
            _ => ("the current branch", "the incoming change"),
        }
    }

    #[must_use]
    pub fn args(self, verb: SequenceVerb) -> Vec<String> {
        vec![self.command().to_owned(), verb.flag().to_owned()]
    }
}

/// Which operation is stopped mid-way, judged from the files git leaves in the git dir.
#[must_use]
pub fn detect_in_progress(exists: impl Fn(&str) -> bool) -> Option<InProgress> {
    let applying_patches = exists("rebase-apply/applying");
    if exists("rebase-merge") || (exists("rebase-apply") && !applying_patches) {
        return Some(InProgress::Rebase);
    }
    if exists("MERGE_HEAD") {
        return Some(InProgress::Merge);
    }
    if exists("CHERRY_PICK_HEAD") {
        return Some(InProgress::CherryPick);
    }
    exists("REVERT_HEAD").then_some(InProgress::Revert)
}

/// Reads the git dir of `root` and reports an operation that is stopped mid-way. Blocking.
pub fn load_in_progress(root: &Path, options: &ReviewOptions) -> Option<InProgress> {
    let out = git_query(root, &["rev-parse", "--absolute-git-dir"], options, 8192).ok()?;
    let git_dir = out.stdout_text().trim().to_owned();
    let git_dir = Path::new(&git_dir);
    detect_in_progress(|name| git_dir.join(name).exists())
}

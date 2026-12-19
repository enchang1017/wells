#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    #[must_use]
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::Mixed => "mixed",
            Self::Hard => "hard",
        }
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

#[must_use]
pub fn reset_args(mode: ResetMode, target: &str) -> Vec<String> {
    owned(&["reset", "-q", mode.flag(), target])
}

#[must_use]
pub fn undo_commit_args() -> Vec<String> {
    owned(&["reset", "-q", "--soft", "HEAD~1"])
}

#[must_use]
pub fn checkout_detached_args(sha: &str) -> Vec<String> {
    owned(&["switch", "--detach", sha])
}

#[must_use]
pub fn create_tag_args(name: &str, sha: &str) -> Vec<String> {
    owned(&["tag", name, sha])
}

#[must_use]
pub fn delete_tag_args(name: &str) -> Vec<String> {
    owned(&["tag", "-d", name])
}

#[must_use]
pub fn push_tag_args(remote: &str, name: &str) -> Vec<String> {
    owned(&[
        "push",
        remote,
        &format!("refs/tags/{name}:refs/tags/{name}"),
    ])
}

fn mainline(merge: bool) -> Vec<String> {
    if merge {
        owned(&["-m", "1"])
    } else {
        Vec::new()
    }
}

#[must_use]
pub fn cherry_pick_args(sha: &str, merge: bool) -> Vec<String> {
    let mut args = owned(&["cherry-pick"]);
    args.extend(mainline(merge));
    args.push(sha.to_owned());
    args
}

#[must_use]
pub fn revert_args(sha: &str, merge: bool) -> Vec<String> {
    let mut args = owned(&["revert", "--no-edit"]);
    args.extend(mainline(merge));
    args.push(sha.to_owned());
    args
}

#[must_use]
pub fn merge_args(branch: &str) -> Vec<String> {
    owned(&["merge", "--no-edit", branch])
}

#[must_use]
pub fn rebase_args(onto: &str) -> Vec<String> {
    owned(&["rebase", onto])
}

#[must_use]
pub fn rename_branch_args(old: &str, new: &str) -> Vec<String> {
    owned(&["branch", "-m", old, new])
}

#[must_use]
pub fn delete_remote_branch_args(remote: &str, branch: &str) -> Vec<String> {
    owned(&["push", remote, "--delete", &format!("refs/heads/{branch}")])
}

#[must_use]
pub fn pull_rebase_args() -> Vec<String> {
    owned(&["pull", "--rebase"])
}

#[must_use]
pub fn fetch_all_args() -> Vec<String> {
    owned(&["fetch", "--all"])
}

#[must_use]
pub fn use_side_args(path: &str, theirs: bool) -> Vec<String> {
    let side = if theirs { "--theirs" } else { "--ours" };
    owned(&["checkout", side, "--", path])
}

/// Rejects tag names git would refuse; same rules as branch names.
pub fn validate_tag_name(raw: &str) -> Result<String, String> {
    super::branches::validate_branch_name(raw)
        .map_err(|_| format!("`{}` is not a valid tag name", raw.trim()))
}

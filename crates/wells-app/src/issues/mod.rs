//! Issue work starts (F58, ADR-0038): `<KEY>-<slug>` git worktrees from the Space folder,
//! the F36 `issue` template (or the default agent) with the issue as first message, and
//! browser links for issue keys.

#[cfg(test)]
mod tests;

use std::path::Path;

use wells_core::issues::GitRun;
pub use wells_core::issues::{
    ISSUE_TEMPLATE, IssueStartPlan, IssueWorktree, WORKTREES_DIR, ensure_issue_worktree,
    plan_issue_start,
};
use wells_core::jira::{is_issue_key, normalize_base_url};

use crate::review::{OpenPlan, ReviewOptions, git_query, plan_open_url};

const SMALL: usize = 64 * 1024;

impl GitRun for ReviewOptions {
    fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        git_query(dir, args, self, SMALL).map(|captured| captured.stdout_text())
    }
}

pub fn plan_open_issue(options: &ReviewOptions, site: &str, key: &str) -> Result<OpenPlan, String> {
    if !is_issue_key(key) {
        return Err(format!("{key:?} is not a Jira issue key"));
    }
    let site = normalize_base_url(site)?;
    let url = format!("{site}/browse/{key}");
    if url.starts_with("https://") {
        return plan_open_url(options, &url);
    }
    let program = options.find("open").ok_or("`open` is not on PATH")?;
    Ok(OpenPlan {
        program,
        args: vec![url],
        label: "browser".to_owned(),
    })
}

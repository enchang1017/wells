//! Issue work starts (F58, ADR-0038): `<KEY>-<slug>` git worktrees from the Space folder,
//! the F36 `issue` template (or the default agent) with the issue as first message, and
//! browser links for issue keys.

mod start;
mod worktree;

#[cfg(test)]
mod tests;

pub use start::{ISSUE_TEMPLATE, IssueStartPlan, plan_issue_start, plan_open_issue};
pub use worktree::{IssueWorktree, WORKTREES_DIR, ensure_issue_worktree};

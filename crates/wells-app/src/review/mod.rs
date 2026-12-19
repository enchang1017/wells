//! Pure review models (F56, ADR-0037): branch and upstream tracking, worktrees, bounded
//! per-file diffs, read-only PR/MR and CI status through `gh`/`glab`, and editor launch.

mod branch;
mod diff;
mod editor;
mod forge;
mod forge_state;
mod run;
mod worktrees;

#[cfg(test)]
mod tests;

pub use branch::{BranchStatus, load_branch_status, parse_porcelain_v2};
pub use diff::{
    DIFF_LINE_CHARS, DIFF_MAX_BYTES, DIFF_MAX_LINES, DiffLine, DiffLineKind, DiffState, FileDiff,
    diff_args, load_file_diff, parse_unified_diff,
};
pub use editor::{EDITORS, OpenPlan, launch, plan_open_in_editor, plan_open_url};
pub use forge::{
    CheckSummary, CiState, ForgeKind, PrState, PullRequest, classify_host, parse_gh_pr,
    parse_glab_mr, remote_host,
};
pub use forge_state::{ForgeState, classify_cli_error, load_forge_state};
pub use run::{
    Captured, FORGE_TIMEOUT, GIT_STEP_TIMEOUT, ReviewOptions, RunError, git_query, run_bounded,
};
pub use worktrees::{WORKTREE_MAX, Worktree, load_worktrees, parse_worktree_list};

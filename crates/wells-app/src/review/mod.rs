//! Pure review models (F56, ADR-0037): branch and upstream tracking, worktrees, bounded
//! per-file diffs, read-only PR/MR and CI status through `gh`/`glab`, and editor launch.
//! Git workbench operations (ADR-0039): staging, hunks, commits, branches, log, stashes,
//! push/pull/fetch and PR/MR creation, each cancellable and run off the UI thread.

mod branch;
mod branches;
mod commit;
mod diff;
mod editor;
mod exec;
mod forge;
mod forge_state;
mod hunks;
mod log;
mod ops;
mod outcome;
mod pr;
mod remote_ops;
mod run;
mod stash;
mod status;
mod worktrees;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod workbench_tests;

pub use branch::{BranchStatus, load_branch_status, parse_porcelain_v2};
pub use branches::{
    BRANCH_LIST_MAX, BranchRef, create_branch_args, delete_branch_args, load_branches,
    parse_branch_refs, switch_args, validate_branch_name,
};
pub use commit::{
    CommitRequest, SUMMARY_SOFT_LIMIT, commit_args, last_commit_message, normalize_message,
    summary_hint, summary_line, validate_commit,
};
pub use diff::{
    DIFF_LINE_CHARS, DIFF_MAX_BYTES, DIFF_MAX_LINES, DiffLine, DiffLineKind, DiffState, FileDiff,
    diff_args, load_file_diff, parse_unified_diff,
};
pub use editor::{EDITORS, OpenPlan, launch, plan_open_in_editor, plan_open_url};
pub use exec::{CancelToken, OP_OUTPUT_MAX_BYTES, OpError, OpOutput, run_cancellable};
pub use forge::{
    CheckSummary, CiState, ForgeKind, PrState, PullRequest, classify_host, parse_gh_pr,
    parse_glab_mr, remote_host,
};
pub use forge_state::{ForgeState, classify_cli_error, load_forge_state};
pub use hunks::{
    Hunk, PATCH_MAX_BYTES, PATCH_MAX_LINES, PatchFile, PatchSource, load_patch, parse_patch,
    patch_args,
};
pub use log::{
    GRAPH_MAX_LANES, LOG_MAX, LOG_PAGE, LogCommit, LogPage, graph_rows, load_commit_files,
    load_log, parse_log, parse_name_status_z,
};
pub use ops::{GitOp, Step, run_git_op};
pub use outcome::{FailureKind, OpKind, OpReport, classify_failure, explain, report_failure};
pub use pr::{PrDraft, build_pr_draft, create_pull_request, draft_text, prefix_issue_key};
pub use remote_ops::{
    PushPreview, build_push_preview, choose_push_remote, fetch_args, list_remotes, pull_args,
};
pub use run::{
    COMMIT_TIMEOUT, Captured, FORGE_TIMEOUT, GIT_STEP_TIMEOUT, NETWORK_TIMEOUT, OP_TIMEOUT,
    ReviewOptions, RunError, git_query, run_bounded,
};
pub use stash::{
    StashEntry, StashVerb, load_stashes, parse_stash_list, stash_args, stash_push_args,
};
pub use status::{
    Change, ChangeKind, STATUS_MAX_FILES, WorkingStatus, load_status, parse_status_v2_z, repo_root,
};
pub use worktrees::{WORKTREE_MAX, Worktree, load_worktrees, parse_worktree_list};

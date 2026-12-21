//! Pure review models (F56, ADR-0037): branch and upstream tracking, worktrees, bounded
//! per-file diffs, read-only PR/MR and CI status through `gh`/`glab`, and editor launch.
//! Git workbench operations (ADR-0039): staging, hunks, commits, branches, log, stashes,
//! push/pull/fetch and PR/MR creation, each cancellable and run off the UI thread.
//! Commit graph (ADR-0040): lane layout, ref pills, commit details, history operations,
//! context menus and merge/rebase/cherry-pick/revert conflict state.

mod branch;
mod branches;
mod commit;
mod conflict;
mod detail;
mod diff;
mod editor;
mod exec;
mod forge;
mod forge_state;
mod graph;
mod history_op;
mod history_ops;
mod hunks;
mod log;
mod menu;
mod ops;
mod outcome;
mod pr;
mod refs;
mod remote_ops;
mod run;
mod search;
mod split_diff;
mod stash;
mod status;
mod worktrees;

#[cfg(test)]
mod graph_tests;
#[cfg(test)]
mod history_tests;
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
pub use conflict::{InProgress, SequenceVerb, detect_in_progress, load_in_progress};
pub use detail::{
    CommitDetail, FileStat, load_commit_detail, load_compare_files, merge_stats, parse_numstat_z,
};
pub use diff::{
    DIFF_LINE_CHARS, DIFF_MAX_BYTES, DIFF_MAX_LINES, DiffLine, DiffLineKind, DiffState, FileDiff,
    diff_args, load_file_diff, parse_unified_diff,
};
pub use editor::{EDITORS, OpenPlan, launch, plan_open_in_editor, plan_open_url};
pub use exec::{
    CancelToken, OP_OUTPUT_MAX_BYTES, OpError, OpOutput, run_cancellable, run_cancellable_capped,
};
pub use forge::{
    CheckSummary, CiState, ForgeKind, PrState, PullRequest, classify_host, parse_gh_pr,
    parse_glab_mr, remote_host,
};
pub use forge_state::{ForgeState, classify_cli_error, load_forge_state};
pub use graph::{Edge, Graph, GraphRow, layout_graph};
pub use history_op::HistoryOp;
pub use history_ops::{ResetMode, validate_tag_name};
pub use hunks::{
    Hunk, PATCH_MAX_BYTES, PATCH_MAX_LINES, PatchFile, PatchSource, load_patch, parse_patch,
    patch_args,
};
pub use log::{
    LOG_MAX, LOG_PAGE, LogCommit, LogPage, LogScope, load_commit_files, load_log, parse_log,
    parse_name_status_z,
};
pub use menu::{MenuAction, MenuItem, MenuTarget, menu_items, menu_op};
pub use ops::{GitOp, Step, run_git_op};
pub use outcome::{FailureKind, OpKind, OpReport, classify_failure, explain, report_failure};
pub use pr::{PrDraft, build_pr_draft, create_pull_request, draft_text, prefix_issue_key};
pub use refs::{
    RefKind, RefPill, TAG_LIST_MAX, TagRef, load_tags, parse_decorations, parse_tags, parse_track,
    split_remote_ref,
};
pub use remote_ops::{
    PushPreview, build_branch_push_preview, build_push_preview, choose_push_remote, fetch_args,
    list_remotes, pull_args,
};
pub use run::{
    COMMIT_TIMEOUT, Captured, FORGE_TIMEOUT, GIT_REPO_ENV, GIT_STEP_TIMEOUT, NETWORK_TIMEOUT,
    OP_TIMEOUT, ReviewOptions, RunError, git_query, run_bounded,
};
pub use search::{relative_time, search_commits, step_match};
pub use split_diff::{
    CellKind, DiffCell, SplitRow, UnifiedRow, hunk_start, split_rows, unified_rows,
};
pub use stash::{
    StashEntry, StashVerb, load_stashes, parse_stash_list, stash_args, stash_push_args,
};
pub use status::{
    Change, ChangeKind, STATUS_MAX_FILES, WorkingStatus, is_not_a_repo_error, load_status,
    parse_status_v2_z, repo_root,
};
pub use worktrees::{WORKTREE_MAX, Worktree, load_worktrees, parse_worktree_list};

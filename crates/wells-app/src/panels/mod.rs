//! Pure models behind the built-in panels (F49, ADR-0036): Space tree, agent list, git
//! changes, output tail and the persistent notification inbox with target resolution.

mod agent_list;
pub(crate) mod git_changes;
mod inbox;
mod inbox_store;
mod output_tail;
mod space_tree;
mod target;

#[cfg(test)]
mod tests;

pub use agent_list::{AgentListFilter, AgentRow, build_agent_rows, compare_rows};
pub use git_changes::{
    GIT_MAX_BYTES, GIT_MAX_FILES, GIT_TIMEOUT, GitChanges, GitFile, GitLoadOptions, GitPanelState,
    load_git_changes, parse_branch_header, parse_porcelain_z,
};
pub use inbox::{INBOX_CAP, Inbox, InboxDraft, InboxEntry, InboxKind, InboxTarget, PushOutcome};
pub use inbox_store::{
    INBOX_FILE_NAME, INBOX_MAX_FILE_BYTES, InboxLoad, InboxWriter, encode_inbox, inbox_path,
    load_inbox, save_inbox, write_atomic,
};
pub use output_tail::{
    OUTPUT_LINE_CHARS, OUTPUT_TAIL_LINES, OutputTail, OutputTarget, resolve_output_target,
    tail_lines,
};
pub use space_tree::{AgentPhase, PaneNode, SpaceNode, TabNode, build_space_tree, session_label};
pub use target::{Located, locate_target};

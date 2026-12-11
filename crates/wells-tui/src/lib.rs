//! Terminal UI dashboard (`ratatui`) for `wells`.
//!
//! Architecture:
//! - [`state`]: Pure [`DashboardState`], Team Tree grouping, Attention Queue, Inspector Panel,
//!   History/Revive filter state, and keyboard state machine.
//! - [`ui`]: Pure `ratatui` layout, Team Tree sidebar, Needs You strip, Agent Inspector Panel,
//!   and modal/overlay rendering (`render`).
//! - [`driver`]: Headless async [`DashboardController`] connected over the daemon Unix socket,
//!   plus off-render-loop git status & audit timeline loading.
//! - [`app`]: RAII [`TerminalGuard`] and interactive [`run_dashboard`] event loop.

pub mod app;
pub mod driver;
pub mod state;
pub mod ui;

pub use app::{TerminalGuard, run_dashboard};
pub use driver::{ControllerUpdate, DEFAULT_PREVIEW_LINES, DashboardController};
pub use state::{
    Action, AgentBadge, AttentionCounts, DashboardState, GitSummary, HistoryOverlayState,
    HistoryTab, InputMode, TimelineEntry, TreeRow, build_team_tree, compare_attention_priority,
    format_wait_duration, parse_command_line, timeline_from_record,
};
pub use ui::{build_inspector_lines, parse_hex_color, render};

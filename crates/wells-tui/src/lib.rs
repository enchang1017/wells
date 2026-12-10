//! Terminal UI dashboard (`ratatui`) for `wells`.
//!
//! Architecture:
//! - [`state`]: Pure [`DashboardState`], Attention Inbox sorting, and keyboard state machine.
//! - [`ui`]: Pure `ratatui` layout and modal rendering (`render`).
//! - [`driver`]: Headless async [`DashboardController`] connected over the daemon Unix socket.
//! - [`app`]: RAII [`TerminalGuard`] and interactive [`run_dashboard`] event loop.

pub mod app;
pub mod driver;
pub mod state;
pub mod ui;

pub use app::{TerminalGuard, run_dashboard};
pub use driver::{DEFAULT_PREVIEW_LINES, DashboardController};
pub use state::{
    Action, AttentionCounts, DashboardState, InputMode, compare_attention_priority,
    parse_command_line,
};
pub use ui::render;

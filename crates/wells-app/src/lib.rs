//! Native macOS GPUI desktop client for `wells`.
//!
//! All state reducers, workspace layout persistence, VT100 cell rendering, keyboard byte
//! encoding, and daemon synchronization are exported here so they can be verified headlessly.

pub mod backend;
pub mod launch;
pub mod layout;
pub mod state;
pub mod terminal;
pub mod ui;

pub use backend::{
    AppBackend, AppBackendConfig, BackendCommand, BackendEvent, resolve_wells_cli_binary,
};
pub use layout::{LayoutConfig, MAX_PANES, PaneMode, SessionFilter, WorkspaceLayout};
pub use state::{
    AgentVisual, AppState, AttentionCounts, GitSummary, HistoryDrawerState, HistoryTab,
    InspectorData, InspectorViewModel, NeedsYouItem, NewSessionDraft, SidebarMemberRow,
    SidebarSection, TeamTabItem, TimelineEntry, format_command_for_copy, format_wait_duration,
    parse_hex_rgb, resolve_agent_visual,
};
pub use terminal::{
    RenderedLine, StyledRun, TerminalColor, TerminalGrid, encode_keystroke, select_terminal_fonts,
};
pub use ui::WellsAppView;

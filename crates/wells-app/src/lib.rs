//! Native macOS GPUI desktop client for `wells`.
//!
//! All state reducers, workspace layout persistence, VT100 cell rendering, keyboard byte
//! encoding, and daemon synchronization are exported here so they can be verified headlessly.

pub mod backend;
mod keymap;
pub mod launch;
pub mod layout;
pub mod state;
pub mod terminal;
pub mod ui;

pub use backend::{
    AppBackend, AppBackendConfig, BackendCommand, BackendEvent, resolve_wells_cli_binary,
};
pub use layout::{
    ClosePaneOutcome, CloseSpaceOutcome, DEFAULT_SPLIT_RATIO, LayoutConfig, MAX_SPLIT_RATIO,
    MIN_SPLIT_RATIO, MoveTabOutcome, NavDirection, PaneId, ParkTabOutcome, ParkedTab,
    SessionFilter, SpaceId, SplitAxis, SplitNode, WorkspaceLayout, WorkspaceSpace, WorkspaceTab,
};
pub use state::{
    AgentVisual, AppState, AttentionCounts, GitSummary, HistoryDrawerState, HistoryTab,
    InspectorData, InspectorViewModel, NeedsYouItem, NewSessionDraft, SidebarMemberRow,
    SidebarSection, SpaceSummary, TeamTabItem, TimelineEntry, format_command_for_copy,
    format_wait_duration, parse_hex_rgb, resolve_agent_visual,
};
pub use terminal::{
    RenderedLine, SELECTION_BG_RGB, SelectionMode, StyledRun, TermCellPos, TermSelection,
    TerminalColor, TerminalGrid, apply_selection_to_line, char_width_for_col, encode_keystroke,
    encode_mouse_wheel, encode_paste_for_mode, extract_selected_text, line_plain_text,
    pixel_to_cell, select_terminal_fonts,
};
pub use ui::WellsAppView;

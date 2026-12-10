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
pub use layout::{SessionFilter, WorkspaceLayout};
pub use state::{AppState, AttentionCounts, NewSessionDraft};
pub use terminal::{RenderedLine, StyledRun, TerminalColor, TerminalGrid, encode_keystroke};
pub use ui::WellsAppView;

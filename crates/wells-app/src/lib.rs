//! Native macOS GPUI desktop client for `wells`.
//!
//! All state reducers, workspace layout persistence, VT100 cell rendering, keyboard byte
//! encoding, and daemon synchronization are exported here so they can be verified headlessly.

pub mod address;
pub mod attention;
pub mod backend;
pub mod closed_tabs;
pub mod daemon_restart;
pub mod daemon_version;
pub mod desktop_actions;
pub mod desktop_diagnostics;
pub mod devtools;
pub mod extension_panels;
pub mod issues;
pub mod keymap;
pub mod launch;
pub mod layout;
pub mod layout_ids;
pub mod layout_merge;
pub mod layout_profiles;
mod layout_scope;
pub mod layout_sync;
pub mod layout_sync_worker;
pub mod machines;
pub mod media;
pub mod panels;
pub mod preferences;
pub mod relaunch;
pub mod remote;
mod restore_spawn;
pub mod review;
pub mod shared_layout;
pub mod state;
pub mod terminal;
pub mod terminal_links;
pub mod theme;
pub mod tool_tab;
pub mod ui;
pub mod workflow_launch;

pub use address::{
    AddressJumpOutcome, is_valid_short_address, parse_session_address_token, resolve_address_target,
};
pub use attention::{
    AgentJumpTarget, AgentLocation, AgentStatusFilter, AlertWatermark, AttentionAlert,
    AttentionTracker, GlobalAgentEntry, UnreadReason, collect_global_agents, count_matching_agents,
    next_agent_in_roster, next_attention_agent, resolve_agent_jump, watermark_for_session,
};
pub use backend::{
    AppBackend, AppBackendConfig, BackendCommand, BackendEvent, resolve_wells_cli_binary,
};
pub use keymap::{
    ActionContext, ActionParamSpec, ActionRegistry, ActionSpec, ConflictingAction,
    ENV_WELLS_KEYMAP_PATH, EffectiveKeymap, KEYMAP_SCHEMA_VERSION, KeyChord, KeyChordParseError,
    KeymapConflict, KeymapLoadReport, KeymapLoadWarning, ShortcutAction, detect_keymap_conflicts,
    resolve_keymap_path, resolve_keymap_path_with_env,
};
pub use layout::{
    ClosePaneOutcome, CloseSpaceOutcome, DEFAULT_SPLIT_RATIO, LayoutConfig, MAX_SPLIT_RATIO,
    MIN_SPLIT_RATIO, MoveTabOutcome, NavDirection, PaneId, SessionFilter, SpaceId, SplitAxis,
    SplitNode, WorkspaceLayout, WorkspaceSpace, WorkspaceTab,
};
pub use media::{
    ClipboardPayload, DEFAULT_STAGED_MEDIA_TTL, MAX_PASTED_IMAGE_BYTES, MediaPasteError,
    MediaPasteItem, MediaPasteNotice, MediaPasteSource, MediaPasteTarget, PastedImageFormat,
    PendingMediaPaste, STAGED_MEDIA_DIR_NAME, STAGED_MEDIA_FILE_PREFIX, StagedMediaFile,
    StagedMediaTracker, check_media_paste_target, cleanup_staged_media, cleanup_staged_media_at,
    default_staged_media_dir, detect_image_dimensions, detect_remote_machine, encode_paths_for_pty,
    extract_clipboard_payload, format_byte_size, format_paths_for_terminal, shell_escape_path,
    shell_escape_str, stage_clipboard_image, stage_clipboard_image_in,
};
pub use preferences::{
    AppPreferences, AttentionDispatchDecision, CELL_WIDTH_STEP, DEFAULT_CELL_WIDTH_SCALE,
    DEFAULT_FONT_FAMILY, DEFAULT_FONT_SIZE_PX, DEFAULT_LINE_HEIGHT_MULTIPLIER,
    DEFAULT_SCROLL_LINES_PER_TICK, ENV_WELLS_PREFERENCES_PATH, FONT_FAMILY_PRESETS,
    LINE_HEIGHT_STEP, MAX_CELL_WIDTH_SCALE, MAX_FONT_SIZE_PX, MAX_LINE_HEIGHT_MULTIPLIER,
    MAX_SCROLL_LINES_PER_TICK, MIN_CELL_WIDTH_SCALE, MIN_FONT_SIZE_PX, MIN_LINE_HEIGHT_MULTIPLIER,
    MIN_SCROLL_LINES_PER_TICK, NotificationSound, PREFERENCES_SCHEMA_VERSION,
    PreferencesLoadReport, PreferencesLoadWarning, PreferencesSession, adjust_scroll_delta_y,
    clamp_cell_width_scale, clamp_line_height_multiplier, clamp_scroll_lines_per_tick,
    dispatch_desktop_attention, env_notifications_disabled, evaluate_attention_dispatch,
    format_desktop_notification_script, normalize_font_family, resolve_preferences_path,
    resolve_preferences_path_with_env,
};
pub use state::{
    AgentVisual, AppState, AttentionCounts, GitSummary, HistoryDrawerState, HistoryTab,
    InspectorData, InspectorViewModel, NeedsYouItem, NewSessionDraft, SidebarMemberRow,
    SidebarSection, SpaceSummary, TeamTabItem, TimelineEntry, format_command_for_copy,
    format_wait_duration, parse_hex_rgb, resolve_agent_visual,
};
pub use terminal::{
    CellSegment, DetectedLink, ImeCompositionState, LinkKind, MAX_TERMINAL_FONT_PX,
    MIN_TERMINAL_FONT_PX, RenderedLine, SEARCH_CURRENT_BG_RGB, SEARCH_CURRENT_FG_RGB,
    SEARCH_MATCH_BG_RGB, SELECTION_BG_RGB, SearchMatch, SelectionMode, StyledRun, TERMINAL_FONT_PX,
    TERMINAL_FONT_ZOOM_STEP_PX, TermCellPos, TermSelection, TerminalColor, TerminalGrid,
    TerminalSearchState, apply_search_highlights, apply_selection_to_line, char_display_width,
    char_width_for_col, clamp_terminal_font_size, compute_scroll_offset_for_line,
    compute_scrollbar_thumb, detect_links_in_line, encode_keystroke, encode_keystroke_with_shift,
    encode_mouse_wheel, encode_paste_for_mode, extract_selected_text, fit_terminal_cells,
    fit_terminal_cells_with_metrics, is_box_drawing_char, line_needs_cell_grid_alignment,
    line_plain_text, link_at_column, pixel_to_cell, resolve_link_target,
    segment_line_for_cell_grid, select_terminal_fonts, terminal_metrics_for_font_size,
    terminal_metrics_for_preferences,
};
pub use theme::{
    MIDNIGHT_ANSI_16, MIDNIGHT_PALETTE, NORD_PALETTE, PAPER_LIGHT_PALETTE, SOLARIZED_DARK_PALETTE,
    ThemePalette, ThemePreset, contrast_ratio, relative_luminance, remap_rendered_line,
    remap_terminal_color,
};
pub use ui::WellsAppView;

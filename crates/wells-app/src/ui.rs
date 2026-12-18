//! Native macOS GPUI desktop view (`WellsAppView`) for `wells-app`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Div, ElementId, ElementInputHandler,
    EntityInputHandler, ExternalPaths, FocusHandle, Focusable, FontFallbacks, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollEvent,
    ScrollHandle, SharedString, Task, UTF16Selection, Window, WindowControlArea, canvas, div, font,
    point, prelude::*, px, rgb, rgba, size,
};
use wells_core::activity::{NativeActivity, read_activity};
use wells_core::{RuntimePaths, now_epoch_ms};
use wells_protocol::{
    AgentState, DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, SessionId, SessionInfo, TeamRole,
};

use crate::attention::{
    AgentJumpTarget, AgentStatusFilter, AttentionAlert, UnreadReason, collect_global_agents,
    next_agent_in_roster, next_attention_agent, resolve_agent_jump,
};
use crate::backend::{AppBackend, BackendCommand, BackendEvent};
use crate::keymap::{
    ActionContext, ActionRegistry, EffectiveKeymap, KeyChord, KeymapLoadWarning, ShortcutAction,
    resolve_keymap_path,
};
use crate::layout::{
    ClosePaneOutcome, DEFAULT_SPLIT_RATIO, NavDirection, PaneId, SplitAxis, SplitNode,
    WorkspaceLayout,
};
use crate::media::{
    ClipboardPayload, DEFAULT_STAGED_MEDIA_TTL, MAX_PASTED_IMAGE_BYTES, MediaPasteError,
    MediaPasteNotice, MediaPasteSource, PastedImageFormat, PendingMediaPaste, StagedMediaTracker,
    check_media_paste_target, extract_clipboard_payload,
};
use crate::peek::{PeekState, collect_background_jobs};
use crate::preferences::{
    AppPreferences, CELL_WIDTH_STEP, DEFAULT_FONT_SIZE_PX, FONT_FAMILY_PRESETS, LINE_HEIGHT_STEP,
    NotificationSound, PreferencesLoadWarning, PreferencesSession, adjust_scroll_delta_y,
    dispatch_desktop_attention, env_notifications_disabled, evaluate_attention_dispatch,
    resolve_preferences_path,
};
use crate::state::{
    AgentVisual, AppState, HistoryTab, InspectorViewModel, NeedsYouItem, format_wait_duration,
    note_live_pane,
};
use crate::terminal::{
    DEFAULT_BG_RGB, DetectedLink, ENV_WELLS_FONT_FAMILY, ImeCompositionState, LinkKind,
    SelectionMode, TERMINAL_FONT_ZOOM_STEP_PX, TERMINAL_PADDING_PX, TermCellPos, TermSelection,
    TerminalGrid, TerminalSearchState, apply_search_highlights, apply_selection_to_line,
    clamp_terminal_font_size, compute_scroll_offset_for_line, compute_scrollbar_thumb,
    encode_keystroke_with_shift, encode_mouse_wheel, encode_paste_for_mode, extract_selected_text,
    fit_terminal_cells_with_metrics, link_at_column, pixel_to_cell, resolve_link_target,
    segment_line_for_cell_grid, select_terminal_fonts, terminal_metrics_for_preferences,
};
use crate::theme::{ThemePalette, ThemePreset, remap_rendered_line};

mod agents_panel;
mod brand;
#[cfg(test)]
mod gui_regression;
mod launcher;
mod peek;
mod spaces;
mod tabs;
mod team_model;
mod team_workspace;

use agents_panel::AgentsPanelState;
use launcher::Launcher;
use spaces::SpaceModalState;
use tabs::TabRenameModalState;
use team_model::{Destination, Surface};
use team_workspace::{Palette, TextTooltip, button};

/// Marks non-interactive titlebar space as draggable and preserves macOS double-click zoom.
pub(super) fn titlebar_drag_container() -> Div {
    div()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                #[cfg(test)]
                TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(|count| count.set(count.get() + 1));
                window.titlebar_double_click();
            }
        })
}

#[cfg(test)]
thread_local! {
    static TITLEBAR_DOUBLE_CLICK_DISPATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "gui-visual"))]
thread_local! {
    static HIT_TARGETS: RefCell<HashMap<String, Bounds<Pixels>>> = RefCell::new(HashMap::new());
}

#[cfg(any(test, feature = "gui-visual"))]
pub(super) fn clear_hit_targets() {
    HIT_TARGETS.with(|targets| targets.borrow_mut().clear());
}

#[cfg(not(any(test, feature = "gui-visual")))]
pub(super) fn clear_hit_targets() {}

#[cfg(any(test, feature = "gui-visual"))]
pub(super) fn with_hit_target<E: ParentElement>(el: E, selector: impl Into<String>) -> E {
    let selector = selector.into();
    el.child(
        gpui::canvas(
            move |bounds, _window, _cx| {
                HIT_TARGETS.with(|targets| {
                    targets.borrow_mut().insert(selector.clone(), bounds);
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

#[cfg(not(any(test, feature = "gui-visual")))]
pub(super) fn with_hit_target<E: ParentElement>(el: E, _selector: impl Into<String>) -> E {
    el
}

// Cold slate team workspace palette.
const COLOR_BG_BASE: u32 = DEFAULT_BG_RGB; // #0D1117

const COLOR_ACCENT_SKY: u32 = 0x66D6FF;
const COLOR_ACCENT_AMBER: u32 = 0xF59E0B;
const COLOR_ACCENT_RED: u32 = 0xF87171;
const COLOR_ACCENT_EMERALD: u32 = 0x34D399;
const COLOR_ACCENT_GOLD: u32 = 0xFBBF24;

const COLOR_TEXT_SECONDARY: u32 = 0x98AABC;
const COLOR_TEXT_MUTED: u32 = 0x6E7681;

pub(super) fn workspace_overlay(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x05080ECC))
        .occlude()
        .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
}

/// Width of the dockable right-side Agent Inspector panel.
const INSPECTOR_WIDTH: f32 = 320.0;

/// Width/height of interactive draggable split dividers in logical pixels.
const SPLIT_DIVIDER_PX: f32 = 4.0;

/// Polling cadence for draining [`AppBackend`] updates into GPUI (120 FPS responsive batching).
const BACKEND_POLL_INTERVAL: Duration = Duration::from_millis(8);
const ACTIVITY_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Per-pane runtime terminal state owned by [`WellsAppView`], keyed dynamically by [`PaneId`].
struct PaneRuntime {
    grid: TerminalGrid,
    scroll_handle: ScrollHandle,
    follow_tail: bool,
    measured: (u16, u16),
    last_viewport_px: Option<(f32, f32)>,
    pending_attach: Option<String>,
    wheel_accum_y: f32,
    selection: Option<TermSelection>,
}

impl Default for PaneRuntime {
    fn default() -> Self {
        Self {
            grid: TerminalGrid::default(),
            scroll_handle: ScrollHandle::new(),
            follow_tail: true,
            measured: (DEFAULT_COLS, DEFAULT_ROWS),
            last_viewport_px: None,
            pending_attach: None,
            wheel_accum_y: 0.0,
            selection: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SettingsTab {
    #[default]
    Workspace,
    Appearance,
    Shortcuts,
}

/// Active mouse drag session resizing a [`SplitNode::Split`] divider.
#[derive(Debug, Clone)]
struct ActiveSplitDrag {
    path: Vec<bool>,
    axis: SplitAxis,
}

/// Root GPUI desktop view connecting the team workspace and terminal panes to the backend.
#[cfg(test)]
type RecordedRawInputs = Rc<RefCell<Vec<(PaneId, Vec<u8>)>>>;

pub struct WellsAppView {
    state: AppState,
    backend: AppBackend,
    layout_path: Option<PathBuf>,
    persist_layout: bool,
    keymap: EffectiveKeymap,
    keymap_path: Option<PathBuf>,
    keymap_warning: Option<KeymapLoadWarning>,
    prefs_session: PreferencesSession,
    preferences_path: Option<PathBuf>,
    preferences_warning: Option<PreferencesLoadWarning>,
    preferences_metrics_dirty: bool,
    available_fonts: Vec<String>,
    window_is_focused: bool,
    #[cfg(test)]
    recorded_attention_dispatches:
        Rc<RefCell<Vec<(AgentState, crate::preferences::AttentionDispatchDecision)>>>,
    panes: HashMap<PaneId, PaneRuntime>,
    spawning_panes: HashSet<PaneId>,
    selecting_pane: Option<PaneId>,
    dragging_split: Option<ActiveSplitDrag>,
    split_bounds: Rc<RefCell<HashMap<Vec<bool>, Bounds<Pixels>>>>,
    dragging_tab: Option<usize>,
    tab_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    terminal_font_family: SharedString,
    terminal_font_fallbacks: FontFallbacks,
    terminal_font_size: f32,
    terminal_line_height: f32,
    terminal_char_width: f32,
    term_search: TerminalSearchState,
    ime: ImeCompositionState,
    media_staging: StagedMediaTracker,
    media_max_image_bytes: usize,
    pending_media_paste: Option<PendingMediaPaste>,
    media_paste_notice: Option<MediaPasteNotice>,
    #[cfg(test)]
    opened_links: Rc<RefCell<Vec<String>>>,
    #[cfg(test)]
    sent_raw_inputs: RecordedRawInputs,
    #[cfg(test)]
    sent_kill_targets: Rc<RefCell<Vec<String>>>,
    peek: PeekState,
    peek_scroll: ScrollHandle,
    last_jumped_peek_session: Option<String>,
    last_inspected_id: Option<String>,
    focus_handle: FocusHandle,
    surface: Surface,
    folded_teams: HashSet<String>,
    palette: Palette,
    agents_panel: AgentsPanelState,
    recent_destinations: Vec<Destination>,
    skill_open: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    settings_keymap_filter: String,
    settings_recording_action: Option<&'static str>,
    settings_keymap_scroll: ScrollHandle,
    settings_appearance_scroll: ScrollHandle,
    space_modal: SpaceModalState,
    tab_rename_modal: TabRenameModalState,
    launcher: Launcher,
    native_activity: HashMap<String, Vec<NativeActivity>>,
    _poll_task: Task<()>,
    _activity_task: Task<()>,
}

impl WellsAppView {
    /// Creates the root desktop view, loads saved workspace layout, connects to `wells-core`,
    /// and starts the async backend drain task.
    pub fn new(
        paths: RuntimePaths,
        layout_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let backend = AppBackend::start(paths.clone());
        let keymap_path = resolve_keymap_path();
        let preferences_path = resolve_preferences_path();
        Self::new_with_backend(
            paths,
            layout_path,
            keymap_path,
            preferences_path,
            None,
            backend,
            window,
            cx,
        )
    }

    /// Match the original Metal snapshot regardless of local preferences or app defaults.
    #[cfg(feature = "gui-visual")]
    pub fn new_for_midnight_snapshot(
        paths: RuntimePaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let backend = AppBackend::start(paths.clone());
        let mut view = Self::new_with_backend(paths, None, None, None, None, backend, window, cx);
        view.prefs_session
            .update_saved(|prefs| prefs.theme_id = ThemePreset::Midnight);
        view
    }

    #[cfg(test)]
    fn new_for_ui_test(
        paths: RuntimePaths,
        layout_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_for_ui_test_with_keymap(paths, layout_path, None, window, cx)
    }

    #[cfg(test)]
    fn new_for_ui_test_with_keymap(
        paths: RuntimePaths,
        layout_path: Option<PathBuf>,
        keymap_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_for_ui_test_with_preferences(paths, layout_path, keymap_path, None, window, cx)
    }

    #[cfg(test)]
    fn new_for_ui_test_with_preferences(
        paths: RuntimePaths,
        layout_path: Option<PathBuf>,
        keymap_path: Option<PathBuf>,
        preferences_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        use crate::backend::AppBackendConfig;
        let mut config = AppBackendConfig::new(paths.clone());
        config.autostart_daemon = false;
        let backend = AppBackend::start_with_config(config);
        let media_dir = paths.state_dir.join("media-paste");
        Self::new_with_backend(
            paths,
            layout_path,
            keymap_path,
            preferences_path,
            Some(media_dir),
            backend,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_backend(
        paths: RuntimePaths,
        layout_path: Option<PathBuf>,
        keymap_path: Option<PathBuf>,
        preferences_path: Option<PathBuf>,
        media_staging_dir: Option<PathBuf>,
        backend: AppBackend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let loaded = layout_path.as_deref().map(WorkspaceLayout::load_from_path);
        let (layout, persist_layout) = match loaded {
            Some(loaded) => (loaded.layout, loaded.persist),
            None => (WorkspaceLayout::default(), false),
        };
        let (keymap, keymap_warning) = match keymap_path.as_deref() {
            Some(path) => {
                let report = EffectiveKeymap::load_from_path(path);
                (report.keymap, report.warning)
            }
            None => (EffectiveKeymap::defaults(), None),
        };
        let (mut preferences, preferences_warning, had_pref_file) =
            match preferences_path.as_deref() {
                Some(path) => {
                    let existed = path.exists();
                    let report = AppPreferences::load_from_path(path);
                    (report.preferences, report.warning, existed)
                }
                None => (AppPreferences::default(), None, false),
            };
        if !had_pref_file && let Some(legacy_font_size) = layout.terminal_font_size {
            preferences.font_size_px = clamp_terminal_font_size(legacy_font_size);
        }
        let prefs_session = PreferencesSession::new(preferences);
        let state = AppState::new(layout);
        let activity_paths = paths.clone();
        backend.send(BackendCommand::RefreshHistory);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let available_fonts = cx.text_system().all_font_names();
        let active_prefs = prefs_session.active();
        let env_font_override = std::env::var(ENV_WELLS_FONT_FAMILY).ok();
        let effective_font = active_prefs.effective_font_override(env_font_override.as_deref());
        let (primary_font, fallback_fonts) =
            select_terminal_fonts(&available_fonts, effective_font);
        let terminal_font_size = active_prefs.font_size_px;
        let (fallback_char_width, terminal_line_height) = terminal_metrics_for_preferences(
            terminal_font_size,
            active_prefs.line_height_multiplier,
            active_prefs.cell_width_scale,
        );
        let terminal_font_family = SharedString::from(primary_font);
        let terminal_font_fallbacks = FontFallbacks::from_fonts(fallback_fonts);
        let mut mono_font = font(terminal_font_family.clone());
        mono_font.fallbacks = Some(terminal_font_fallbacks.clone());
        let mono_font_id = window.text_system().resolve_font(&mono_font);
        let terminal_char_width = window
            .text_system()
            .ch_advance(mono_font_id, px(terminal_font_size))
            .ok()
            .map(|width| width.as_f32())
            .filter(|width| width.is_finite() && (4.0..=32.0).contains(width))
            .map(|base| (base * active_prefs.cell_width_scale).clamp(4.0, 48.0))
            .unwrap_or(fallback_char_width);
        let window_is_focused = window.is_window_active();

        let poll_task = cx.spawn(async move |this, cx| {
            let mut last_session_refresh = std::time::Instant::now();
            loop {
                cx.background_executor().timer(BACKEND_POLL_INTERVAL).await;
                let alive = this
                    .update(cx, |view, cx| {
                        if view.state.daemon_connected
                            && last_session_refresh.elapsed() >= Duration::from_millis(750)
                        {
                            view.backend.send(BackendCommand::Refresh);
                            view.refresh_open_peek();
                            last_session_refresh = std::time::Instant::now();
                        }
                        if view.drain_backend_events() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let activity_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ACTIVITY_POLL_INTERVAL).await;
                let Ok(owners) = this.update(cx, |view, _| {
                    view.state
                        .sessions
                        .iter()
                        .filter(|session| {
                            view.state.daemon_connected && !session.process.is_exited()
                        })
                        .map(|session| session.id.as_str().to_owned())
                        .collect::<Vec<_>>()
                }) else {
                    break;
                };
                let paths = activity_paths.clone();
                let activity = cx
                    .background_executor()
                    .spawn(async move {
                        owners
                            .into_iter()
                            .filter_map(|id| {
                                let activities = read_activity(&paths, &id).unwrap_or_default();
                                (!activities.is_empty()).then_some((id, activities))
                            })
                            .collect::<HashMap<_, _>>()
                    })
                    .await;
                if this
                    .update(cx, |view, cx| {
                        let activity = if view.state.daemon_connected {
                            activity
                        } else {
                            HashMap::new()
                        };
                        let changed = view.native_activity != activity;
                        view.native_activity = activity;
                        if changed || !view.surface.is_terminal() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let media_staging = match media_staging_dir {
            Some(dir) => StagedMediaTracker::new(dir),
            None => {
                let tracker = StagedMediaTracker::default_system();
                tracker.cleanup_stale(DEFAULT_STAGED_MEDIA_TTL);
                tracker
            }
        };

        let mut panes = HashMap::new();
        for pane_id in state.layout.all_pane_ids() {
            panes.insert(pane_id, PaneRuntime::default());
        }

        Self {
            state,
            backend,
            layout_path,
            persist_layout,
            keymap,
            keymap_path,
            keymap_warning,
            prefs_session,
            preferences_path,
            preferences_warning,
            preferences_metrics_dirty: false,
            available_fonts,
            window_is_focused,
            #[cfg(test)]
            recorded_attention_dispatches: Rc::new(RefCell::new(Vec::new())),
            panes,
            spawning_panes: HashSet::new(),
            selecting_pane: None,
            dragging_split: None,
            split_bounds: Rc::new(RefCell::new(HashMap::new())),
            dragging_tab: None,
            tab_bounds: Rc::new(RefCell::new(HashMap::new())),
            terminal_font_family,
            terminal_font_fallbacks,
            terminal_font_size,
            terminal_line_height,
            terminal_char_width,
            term_search: TerminalSearchState::default(),
            ime: ImeCompositionState::default(),
            media_staging,
            media_max_image_bytes: MAX_PASTED_IMAGE_BYTES,
            pending_media_paste: None,
            media_paste_notice: None,
            #[cfg(test)]
            opened_links: Rc::new(RefCell::new(Vec::new())),
            #[cfg(test)]
            sent_raw_inputs: Rc::new(RefCell::new(Vec::new())),
            #[cfg(test)]
            sent_kill_targets: Rc::new(RefCell::new(Vec::new())),
            peek: PeekState::default(),
            peek_scroll: ScrollHandle::new(),
            last_jumped_peek_session: None,
            last_inspected_id: None,
            focus_handle,
            surface: Surface::Terminal,
            folded_teams: HashSet::new(),
            palette: Palette::default(),
            agents_panel: AgentsPanelState::default(),
            recent_destinations: Vec::new(),
            skill_open: false,
            settings_open: false,
            settings_tab: SettingsTab::Workspace,
            settings_keymap_filter: String::new(),
            settings_recording_action: None,
            settings_keymap_scroll: ScrollHandle::new(),
            settings_appearance_scroll: ScrollHandle::new(),
            space_modal: SpaceModalState::default(),
            tab_rename_modal: TabRenameModalState::default(),
            launcher: Launcher::default(),
            native_activity: HashMap::new(),
            _poll_task: poll_task,
            _activity_task: activity_task,
        }
    }

    /// Returns the laid-out window bounds of an interactive UI hit target from the latest frame.
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn hit_target_bounds(&self, selector: &str) -> Option<Bounds<Pixels>> {
        HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
    }

    /// Returns whether the view is currently connected to a live `wells-core` daemon.
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn is_daemon_connected(&self) -> bool {
        self.state.daemon_connected
    }

    /// Returns the number of sessions currently known to the view.
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn session_count(&self) -> usize {
        self.state.sessions.len()
    }

    /// Returns `true` if any live terminal pane has rendered `needle` in its VT100 grid.
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn has_rendered_text(&self, needle: &str) -> bool {
        self.panes.values().any(|rt| {
            rt.grid
                .rendered_lines()
                .iter()
                .any(|line| crate::line_plain_text(line).contains(needle))
        })
    }

    /// Returns a compact diagnostic snapshot of active panels, tabs, and panes for E2E checks.
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn e2e_snapshot(&self) -> (usize, usize, bool, bool, bool, bool, bool) {
        (
            self.state.layout.tabs().len(),
            self.state.layout.active_tab().pane_count(),
            self.palette.open,
            self.settings_open,
            self.state.layout.inspector_open,
            self.agents_panel.open,
            self.state.history.open,
        )
    }

    /// Manually drains pending backend events (helpful in deterministic visual/E2E runners).
    #[cfg(any(test, feature = "gui-visual"))]
    pub fn poll_backend_now(&mut self) -> bool {
        self.drain_backend_events()
    }

    pub(super) fn theme(&self) -> ThemePalette {
        self.prefs_session.active().theme_id.palette()
    }

    // Previously fixed Midnight controls retain their original colors for existing presets.
    fn workspace_chrome(&self) -> ThemePalette {
        match self.prefs_session.active().theme_id {
            ThemePreset::BlackGold => self.theme(),
            _ => ThemePreset::Midnight.palette(),
        }
    }

    fn apply_mono_font<E: Styled>(&self, mut el: E) -> E {
        let text_style = el.text_style();
        text_style.font_family = Some(self.terminal_font_family.clone());
        text_style.font_fallbacks = Some(self.terminal_font_fallbacks.clone());
        el
    }

    fn ensure_pane_runtimes(&mut self) {
        let valid: HashSet<PaneId> = self.state.layout.all_pane_ids().into_iter().collect();
        for &pane_id in &valid {
            self.panes.entry(pane_id).or_default();
        }
        self.panes.retain(|pane_id, _| valid.contains(pane_id));
        self.state
            .live_panes
            .retain(|pane_id, _| valid.contains(pane_id));
        self.spawning_panes
            .retain(|pane_id| valid.contains(pane_id));
        if let Some(sel_pane) = self.selecting_pane
            && !valid.contains(&sel_pane)
        {
            self.selecting_pane = None;
        }
    }

    fn pane_runtime_mut(&mut self, pane_id: PaneId) -> &mut PaneRuntime {
        self.panes.entry(pane_id).or_default()
    }

    fn save_layout(&self) {
        if !self.persist_layout {
            return;
        }
        if let Some(path) = &self.layout_path {
            let _ = self.state.layout.save_to_path(path);
        }
    }

    fn request_inspector_refresh(&mut self, force: bool) {
        if !self.state.layout.inspector_open {
            return;
        }
        let Some(active_id) = self.state.layout.active_session_id().map(str::to_owned) else {
            self.last_inspected_id = None;
            return;
        };
        if !force && self.last_inspected_id.as_deref() == Some(active_id.as_str()) {
            return;
        }
        let Some(session) = self.state.session_by_id(&active_id) else {
            return;
        };
        let effective_cwd = session
            .meta
            .worktree_path
            .clone()
            .unwrap_or_else(|| session.cwd.clone());
        self.last_inspected_id = Some(active_id.clone());
        self.backend.send(BackendCommand::RefreshInspector {
            session_id: active_id,
            cwd: effective_cwd,
        });
    }

    fn assign_and_attach(&mut self, pane_id: PaneId, session_id: String) {
        if !self.state.layout.contains_pane(pane_id) {
            return;
        }
        let already_live = self
            .state
            .live_panes
            .get(&pane_id)
            .is_some_and(|id| id == &session_id)
            && self.state.layout.session_for_pane(pane_id) == Some(session_id.as_str());
        self.state.layout.restore_sidebar_session(&session_id);
        self.spawning_panes.remove(&pane_id);
        self.state
            .layout
            .assign_session_to_pane(pane_id, Some(session_id.clone()));
        self.save_layout();
        self.request_inspector_refresh(false);
        if already_live {
            return;
        }
        self.clear_pane_interaction(pane_id);
        self.pane_runtime_mut(pane_id).pending_attach = Some(session_id.clone());
        self.backend.send(BackendCommand::AttachPane {
            pane_id,
            target: session_id,
        });
    }

    fn focus_session_in_workspace(&mut self, session_id: String) {
        self.last_jumped_peek_session = None;
        self.state.layout.restore_sidebar_session(&session_id);
        self.state.mark_session_read(&session_id);
        self.record_recent_destination(Destination::Terminal(session_id.clone()));
        self.show_terminal();
        if let Some(existing_pane) = self.state.layout.find_pane_by_session(&session_id) {
            self.state.layout.focus_pane(existing_pane);
            self.save_layout();
            self.sync_pane_attachments();
            self.request_inspector_refresh(false);
            return;
        }
        let focused = self.state.layout.focused_pane_id();
        let pane_id = if self.state.layout.active_session_id().is_none()
            && !self.spawning_panes.contains(&focused)
        {
            focused
        } else {
            self.state.layout.new_tab(None).1
        };
        self.assign_and_attach(pane_id, session_id);
    }

    /// Unified cross-Space agent jump entry point (`F30`):
    /// - If mounted in ANY Space/Tab/Pane -> switches Space, Tab, and Pane and focuses it.
    /// - If it is an unpaned background subagent or parked session -> opens the F29 Peek panel.
    /// - If it is an unpaned, unparked top-level session -> mounts/focuses it in workspace.
    ///
    /// Always clears the target session's unread state consistently across all surfaces.
    pub(super) fn jump_to_session(&mut self, session_id: &str) -> bool {
        let Some(target) = resolve_agent_jump(session_id, &self.state) else {
            return false;
        };
        self.state.clear_text_focus();
        self.selecting_pane = None;
        self.dragging_split = None;
        match target {
            AgentJumpTarget::FocusPane {
                pane_id,
                session_id,
                ..
            } => {
                self.last_jumped_peek_session = None;
                self.peek.dismiss_if_unpinned();
                self.state.layout.restore_sidebar_session(&session_id);
                if let Some(team_id) = self
                    .state
                    .session_by_id(&session_id)
                    .and_then(|s| s.meta.team_id.clone())
                {
                    self.folded_teams.remove(&team_id);
                }
                self.show_terminal();
                self.state.layout.focus_pane(pane_id);
                self.state.mark_session_read(&session_id);
                self.record_recent_destination(Destination::Terminal(session_id));
                self.save_layout();
                self.sync_pane_attachments();
                self.request_inspector_refresh(false);
                true
            }
            AgentJumpTarget::OpenPeek { session_id } => {
                self.last_jumped_peek_session = Some(session_id.clone());
                self.open_peek_session(session_id);
                true
            }
            AgentJumpTarget::MountInWorkspace { session_id } => {
                self.last_jumped_peek_session = None;
                self.peek.dismiss_if_unpinned();
                if let Some(team_id) = self
                    .state
                    .session_by_id(&session_id)
                    .and_then(|s| s.meta.team_id.clone())
                {
                    self.folded_teams.remove(&team_id);
                }
                self.focus_session_in_workspace(session_id);
                true
            }
        }
    }

    /// Unified Notification Jump handler (`F30`): closes blocking overlays, jumps across Spaces
    /// (or opens Peek for background subagents), and marks the target session read.
    pub fn jump_from_notification(&mut self, session_id: &str) -> bool {
        self.close_overlays();
        self.jump_to_session(session_id)
    }

    /// Returns the currently focused or peek-navigated session ID for Prev/Next Agent stepping.
    pub(super) fn current_navigated_session_id(&self) -> Option<&str> {
        if let Some(ref sid) = self.last_jumped_peek_session
            && ((self.peek.open && self.peek.session_id.as_deref() == Some(sid.as_str()))
                || (self.agents_panel.open && self.state.session_by_id(sid).is_some()))
        {
            return Some(sid.as_str());
        }
        self.state.layout.active_session_id()
    }

    pub(super) fn jump_to_next_attention_agent(&mut self) {
        let roster = collect_global_agents(&self.state, &self.state.attention);
        let current = self.current_navigated_session_id();
        if let Some(target) = next_attention_agent(&roster, current) {
            self.jump_to_session(&target.session_id);
        } else {
            self.state.status_banner =
                Some("No agents need attention or have unread output".to_owned());
        }
    }

    fn sync_pane_attachments(&mut self) {
        // Auto-select the highest-priority session into an empty single-pane initial workspace.
        let active_panes = self.state.layout.pane_ids();
        if self.state.layout.spaces.len() == 1
            && self.state.layout.tabs().len() == 1
            && active_panes.len() == 1
        {
            let sole = active_panes[0];
            if self.state.layout.session_for_pane(sole).is_none()
                && !self.spawning_panes.contains(&sole)
                && let Some(first) = self.state.sessions.iter().find(|session| {
                    !self
                        .state
                        .layout
                        .is_sidebar_session_dismissed(session.id.as_str())
                        && !self.state.layout.is_session_parked(session.id.as_str())
                })
            {
                self.state
                    .layout
                    .assign_session_to_pane(sole, Some(first.id.as_str().to_owned()));
            }
        }

        let all_panes = self.state.layout.all_pane_ids();
        let valid_set: HashSet<PaneId> = all_panes.iter().copied().collect();

        // Detach any live pane that no longer exists in the layout.
        let stale_panes: Vec<PaneId> = self
            .state
            .live_panes
            .keys()
            .copied()
            .filter(|pid| !valid_set.contains(pid))
            .collect();
        self.cleanup_detached_panes(stale_panes);

        for pane_id in all_panes {
            self.panes.entry(pane_id).or_default();
            match self
                .state
                .layout
                .session_for_pane(pane_id)
                .map(str::to_owned)
            {
                Some(target) => {
                    let live = self
                        .state
                        .live_panes
                        .get(&pane_id)
                        .is_some_and(|id| id == &target);
                    let pending = self
                        .panes
                        .get(&pane_id)
                        .and_then(|rt| rt.pending_attach.as_deref())
                        == Some(target.as_str());
                    if !live && !pending {
                        self.pane_runtime_mut(pane_id).pending_attach = Some(target.clone());
                        self.backend
                            .send(BackendCommand::AttachPane { pane_id, target });
                    }
                }
                None => {
                    if let Some(rt) = self.panes.get_mut(&pane_id) {
                        rt.pending_attach = None;
                    }
                    if self.state.live_panes.remove(&pane_id).is_some() {
                        self.backend.send(BackendCommand::DetachPane { pane_id });
                    }
                }
            }
        }
        self.request_inspector_refresh(false);
    }

    fn cleanup_detached_panes(&mut self, detached: Vec<PaneId>) {
        for pane_id in detached {
            self.panes.remove(&pane_id);
            self.state.live_panes.remove(&pane_id);
            self.spawning_panes.remove(&pane_id);
            if self.selecting_pane == Some(pane_id) {
                self.selecting_pane = None;
            }
            if self
                .pending_media_paste
                .as_ref()
                .is_some_and(|pending| pending.target.pane_id == pane_id)
            {
                self.discard_pending_media_paste();
            }
            if self
                .media_paste_notice
                .as_ref()
                .is_some_and(|notice| notice.pane_id == Some(pane_id))
            {
                self.media_paste_notice = None;
            }
            self.backend.send(BackendCommand::DetachPane { pane_id });
        }
    }

    fn split_focused_pane(&mut self, axis: SplitAxis) {
        self.show_terminal();
        self.state.history.close();

        let cwd = self.state.focused_session_cwd();
        let prev_pane = self.state.layout.focused_pane_id();
        let (prev_cols, prev_rows) = self
            .panes
            .get(&prev_pane)
            .map(|rt| rt.measured)
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
        let (cols, rows) = match axis {
            SplitAxis::Horizontal => ((prev_cols / 2).max(20), prev_rows.max(6)),
            SplitAxis::Vertical => (prev_cols.max(20), (prev_rows / 2).max(6)),
        };

        let new_pane_id = self.state.layout.split_focused(axis);
        let mut rt = PaneRuntime {
            measured: (cols, rows),
            ..PaneRuntime::default()
        };
        rt.grid.resize(cols, rows);
        self.panes.insert(new_pane_id, rt);
        self.spawning_panes.insert(new_pane_id);
        self.save_layout();
        self.request_inspector_refresh(false);

        self.backend.send(BackendCommand::SpawnIntoPane {
            pane_id: new_pane_id,
            name: None,
            command: Vec::new(),
            cwd,
            cols,
            rows,
        });
    }

    fn open_new_tab(&mut self) {
        self.open_new_tab_command(Vec::new());
    }

    fn open_new_tab_command(&mut self, command: Vec<String>) {
        self.show_terminal();
        self.state.history.close();

        let cwd = self.state.focused_session_cwd();
        let prev_pane = self.state.layout.focused_pane_id();
        let (cols, rows) = self
            .panes
            .get(&prev_pane)
            .map(|rt| rt.measured)
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));

        let (_tab_id, pane_id) = self.state.layout.new_tab(None);
        let mut rt = PaneRuntime {
            measured: (cols, rows),
            ..PaneRuntime::default()
        };
        rt.grid.resize(cols, rows);
        self.panes.insert(pane_id, rt);
        self.spawning_panes.insert(pane_id);
        self.save_layout();
        self.request_inspector_refresh(false);

        self.backend.send(BackendCommand::SpawnIntoPane {
            pane_id,
            name: None,
            command,
            cwd,
            cols,
            rows,
        });
    }

    fn close_pane_by_id(&mut self, pane_id: PaneId, window: &mut Window) {
        self.dragging_split = None;
        match self.state.layout.close_pane_dismissing_sidebar(pane_id) {
            ClosePaneOutcome::ClosedPane { detached, .. }
            | ClosePaneOutcome::ClosedTab { detached, .. } => {
                self.cleanup_detached_panes(detached);
                self.save_layout();
                self.request_inspector_refresh(false);
            }
            ClosePaneOutcome::PinnedTabProtected => {
                self.state.status_banner = Some("Tab is pinned — unpin before closing".to_owned());
            }
            ClosePaneOutcome::CloseWindow => {
                window.remove_window();
            }
        }
    }

    fn close_focused_pane(&mut self, window: &mut Window) {
        let pane_id = self.state.layout.focused_pane_id();
        self.close_pane_by_id(pane_id, window);
    }

    fn close_tab_by_index(&mut self, index: usize, window: &mut Window) {
        self.dragging_split = None;
        match self.state.layout.close_tab_dismissing_sidebar(index) {
            ClosePaneOutcome::ClosedTab { detached, .. }
            | ClosePaneOutcome::ClosedPane { detached, .. } => {
                self.cleanup_detached_panes(detached);
                self.save_layout();
                self.request_inspector_refresh(false);
            }
            ClosePaneOutcome::PinnedTabProtected => {
                self.state.status_banner = Some("Tab is pinned — unpin before closing".to_owned());
            }
            ClosePaneOutcome::CloseWindow => {
                window.remove_window();
            }
        }
    }

    fn select_workspace_tab(&mut self, index: usize) {
        self.last_jumped_peek_session = None;
        self.peek.dismiss_if_unpinned();
        if index < self.state.layout.tabs().len() {
            self.show_terminal();
        }
        if self.state.layout.select_tab(index) {
            if let Some(session_id) = self.state.layout.active_session_id().map(str::to_owned) {
                self.state.mark_session_read(&session_id);
                self.record_recent_destination(Destination::Terminal(session_id));
            }
            if let Some(id) = self.selected_team_id().map(str::to_owned) {
                self.folded_teams.remove(&id);
            }
            self.dragging_split = None;
            self.state.clear_text_focus();
            self.save_layout();
            self.sync_pane_attachments();
            self.request_inspector_refresh(false);
        }
    }

    fn cycle_pane_focus(&mut self, delta: isize) {
        self.last_jumped_peek_session = None;
        self.peek.dismiss_if_unpinned();
        self.state.clear_text_focus();
        self.state.layout.cycle_focus(delta);
        if let Some(session_id) = self.state.layout.active_session_id().map(str::to_owned) {
            self.state.mark_session_read(&session_id);
            self.record_recent_destination(Destination::Terminal(session_id));
        }
        self.save_layout();
        self.request_inspector_refresh(false);
    }

    fn navigate_pane_focus(&mut self, dir: NavDirection) {
        self.last_jumped_peek_session = None;
        self.peek.dismiss_if_unpinned();
        self.state.clear_text_focus();
        self.state.layout.navigate_focus(dir);
        if let Some(session_id) = self.state.layout.active_session_id().map(str::to_owned) {
            self.state.mark_session_read(&session_id);
            self.record_recent_destination(Destination::Terminal(session_id));
        }
        self.save_layout();
        self.request_inspector_refresh(false);
    }

    fn cycle_workspace_tab(&mut self, delta: isize) {
        let count = self.state.layout.tabs().len();
        if count < 2 {
            return;
        }
        let next = (self.state.layout.active_tab_index() as isize + delta)
            .rem_euclid(count as isize) as usize;
        self.select_workspace_tab(next);
    }

    fn cycle_agent_focus(&mut self, delta: isize) {
        self.cycle_agent_focus_filtered(delta, AgentStatusFilter::All);
    }

    pub(super) fn cycle_agent_focus_filtered(&mut self, delta: isize, filter: AgentStatusFilter) {
        let roster = collect_global_agents(&self.state, &self.state.attention);
        let current = self.current_navigated_session_id();
        if let Some(target) = next_agent_in_roster(&roster, current, delta, filter) {
            self.jump_to_session(&target.session_id);
        } else {
            self.state.status_banner = Some(format!("No agents matching {}", filter.label()));
        }
    }

    fn dispatch_attention_alert(&mut self, alert: AttentionAlert) {
        let decision = evaluate_attention_dispatch(
            self.prefs_session.active(),
            alert.state,
            self.window_is_focused,
            env_notifications_disabled(),
        );
        #[cfg(test)]
        {
            self.recorded_attention_dispatches
                .borrow_mut()
                .push((alert.state, decision));
        }
        let title = format!("wells: {}", alert.session_name);
        let subtitle = match alert.state {
            AgentState::Blocked => "Needs You",
            AgentState::Error => "Error",
            AgentState::Done => "Done",
            AgentState::Working => "Working",
            AgentState::Idle => "Idle",
        };
        dispatch_desktop_attention(decision, &title, subtitle, &alert.body);
    }

    fn send_terminal_edit(&mut self, bytes: &[u8]) {
        if let Some(pane_id) = terminal_input_target(&self.state, &self.surface) {
            self.backend.send(BackendCommand::SendRawInput {
                pane_id,
                bytes: bytes.to_vec(),
            });
        }
    }

    fn terminal_edit_target_available(&self) -> bool {
        self.surface.is_terminal()
            && self.pending_media_paste.is_none()
            && !self.state.history.open
            && !self.space_modal.open
            && !self.tab_rename_modal.open
            && !self.state.quick_reply_focused
            && !self.state.banner_reply_focused
    }

    fn drain_backend_events(&mut self) -> bool {
        let mut changed = false;
        while let Some(event) = self.backend.try_recv() {
            changed = true;
            match event {
                BackendEvent::Connected(connected) => {
                    if connected {
                        self.state.daemon_connected = true;
                        self.state.status_banner = Some("Connected to wells daemon".to_owned());
                    } else {
                        self.state.on_daemon_disconnected();
                        self.state.status_banner =
                            Some("Disconnected — reconnecting to wells daemon...".to_owned());
                        self.state.live_panes.clear();
                        self.native_activity.clear();
                        self.spawning_panes.clear();
                        for rt in self.panes.values_mut() {
                            rt.pending_attach = None;
                        }
                    }
                }
                BackendEvent::SessionsReplaced(sessions) => {
                    let previous_dismissal_count =
                        self.state.layout.dismissed_sidebar_sessions.len();
                    let (cleared, alerts) = self.state.reconcile_sessions_with_alerts(sessions);
                    if self.state.layout.dismissed_sidebar_sessions.len()
                        != previous_dismissal_count
                    {
                        self.save_layout();
                    }
                    for pane_id in cleared {
                        if let Some(rt) = self.panes.get_mut(&pane_id) {
                            rt.grid.reset();
                            rt.pending_attach = None;
                        }
                        self.clear_pane_interaction(pane_id);
                        self.state.live_panes.remove(&pane_id);
                        self.backend.send(BackendCommand::DetachPane { pane_id });
                    }
                    self.peek.reconcile_sessions(&self.state.sessions);
                    self.sync_pane_attachments();
                    for alert in alerts {
                        self.dispatch_attention_alert(alert);
                    }
                }
                BackendEvent::DaemonEvent(daemon_event) => {
                    let newly_spawned_id = match daemon_event.as_ref() {
                        DaemonEvent::SessionSpawned { session, .. } => {
                            Some(session.id.as_str().to_owned())
                        }
                        _ => None,
                    };
                    let touches_inspected = self
                        .state
                        .layout
                        .active_session_id()
                        .is_some_and(|id| id == daemon_event.session_id().as_str());
                    let (cleared, alert) = self.state.apply_event_with_alert(&daemon_event);
                    for pane_id in cleared {
                        if let Some(rt) = self.panes.get_mut(&pane_id) {
                            rt.grid.reset();
                            rt.pending_attach = None;
                        }
                        self.clear_pane_interaction(pane_id);
                        self.state.live_panes.remove(&pane_id);
                        self.backend.send(BackendCommand::DetachPane { pane_id });
                    }
                    if let Some(alert) = alert {
                        self.dispatch_attention_alert(alert);
                    }
                    if let Some(id) = newly_spawned_id {
                        let focused = self.state.layout.focused_pane_id();
                        if self.state.layout.active_session_id().is_none()
                            && !self.spawning_panes.contains(&focused)
                        {
                            self.assign_and_attach(focused, id);
                        }
                    }
                    if touches_inspected && self.state.layout.inspector_open {
                        self.request_inspector_refresh(true);
                    }
                }
                BackendEvent::PaneSpawned { pane_id, session } => {
                    self.launcher_spawned(pane_id);
                    self.spawning_panes.remove(&pane_id);
                    if let Some(id) = &session.meta.team_id {
                        self.folded_teams.remove(id);
                    }
                    let sid = session.id.as_str().to_owned();
                    let label = session
                        .name
                        .clone()
                        .unwrap_or_else(|| short_session_id(&sid));
                    self.state.upsert_session(*session);
                    if self.state.layout.contains_pane(pane_id) {
                        self.state
                            .layout
                            .assign_session_to_pane(pane_id, Some(sid.clone()));
                        self.clear_pane_interaction(pane_id);
                        self.pane_runtime_mut(pane_id).pending_attach = Some(sid);
                        self.save_layout();
                        self.request_inspector_refresh(false);
                    }
                    self.state.status_banner = Some(format!("Spawned {label}"));
                }
                BackendEvent::PaneSpawnFailed { pane_id, message } => {
                    self.launcher_spawn_failed(pane_id, &message);
                    self.spawning_panes.remove(&pane_id);
                    self.state.status_banner = Some(message);
                }
                BackendEvent::SessionAdopted(session) => {
                    self.state.upsert_session((*session).clone());
                    self.adoption_succeeded(&session);
                    if self.state.layout.inspector_open
                        && self
                            .state
                            .layout
                            .active_session_id()
                            .is_some_and(|id| id == session.id.as_str())
                    {
                        self.request_inspector_refresh(true);
                    }
                }
                BackendEvent::AdoptSessionFailed {
                    session_id,
                    message,
                } => {
                    self.adoption_failed(&session_id, &message);
                    self.state.status_banner = Some(message.clone());
                }
                BackendEvent::HistoryLoaded { sessions, teams } => {
                    self.state.history.apply_loaded(sessions, teams);
                }
                BackendEvent::LaunchFolderInspected { request_id, result } => {
                    self.apply_launcher_folder(request_id, result);
                }
                BackendEvent::InspectorLoaded(data) => {
                    self.state.inspector_cache = Some(data);
                }
                BackendEvent::PeekLoaded {
                    session_id,
                    content,
                } => {
                    if self
                        .peek
                        .apply_snapshot(&session_id, &content, now_epoch_ms())
                    {
                        self.peek_scroll.scroll_to_bottom();
                    }
                }
                BackendEvent::PeekFailed {
                    session_id,
                    message,
                } => {
                    self.peek.apply_error(&session_id, message);
                }
                BackendEvent::PaneSnapshot {
                    pane_id,
                    session_id,
                    bytes,
                    scrollback_lines,
                } => {
                    self.accept_snapshot(pane_id, &session_id, &bytes, &scrollback_lines);
                    if self.term_search.open && self.state.layout.focused_pane_id() == pane_id {
                        self.recompute_terminal_search(false, false);
                    }
                }
                BackendEvent::PaneOutput {
                    pane_id,
                    session_id,
                    bytes,
                } => {
                    if self
                        .state
                        .live_panes
                        .get(&pane_id)
                        .is_some_and(|id| id == session_id.as_str())
                        && self.state.layout.session_for_pane(pane_id) == Some(session_id.as_str())
                        && let Some(rt) = self.panes.get_mut(&pane_id)
                    {
                        let was_alt = rt.grid.alternate_screen();
                        rt.grid.feed(&bytes);
                        let is_alt = rt.grid.alternate_screen();
                        if was_alt != is_alt {
                            rt.selection = None;
                            rt.wheel_accum_y = 0.0;
                            rt.follow_tail = true;
                            if is_alt {
                                rt.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                            } else {
                                rt.scroll_handle.scroll_to_bottom();
                            }
                            if self.selecting_pane == Some(pane_id) {
                                self.selecting_pane = None;
                            }
                        } else if !is_alt && rt.follow_tail {
                            rt.scroll_handle.scroll_to_bottom();
                        }
                        if self.term_search.open && self.state.layout.focused_pane_id() == pane_id {
                            self.recompute_terminal_search(false, false);
                        }
                    }
                }
                BackendEvent::PaneDetached {
                    pane_id,
                    session_id,
                } => {
                    if self
                        .state
                        .live_panes
                        .get(&pane_id)
                        .is_some_and(|id| id == session_id.as_str())
                    {
                        self.state.live_panes.remove(&pane_id);
                    }
                }
                BackendEvent::AttachFailed {
                    pane_id,
                    target,
                    message,
                } => {
                    self.state.status_banner = Some(message);
                    if self.state.layout.contains_pane(pane_id) {
                        if let Some(live) = self.state.live_panes.get(&pane_id).cloned() {
                            if let Some(rt) = self.panes.get_mut(&pane_id) {
                                rt.pending_attach = None;
                            }
                            if self.state.layout.session_for_pane(pane_id) != Some(live.as_str()) {
                                self.state
                                    .layout
                                    .assign_session_to_pane(pane_id, Some(live));
                                self.save_layout();
                            }
                        } else if self.state.layout.session_for_pane(pane_id)
                            == Some(target.as_str())
                            || self
                                .panes
                                .get(&pane_id)
                                .and_then(|rt| rt.pending_attach.as_deref())
                                == Some(target.as_str())
                        {
                            self.pane_runtime_mut(pane_id).pending_attach = Some(target);
                        }
                    }
                }
                BackendEvent::Banner(msg) => {
                    self.state.status_banner = Some(msg);
                }
            }
        }
        changed
    }

    fn close_overlays(&mut self) {
        self.palette.open = false;
        self.agents_panel.open = false;
        self.skill_open = false;
        if self.settings_open && self.prefs_session.cancel() {
            self.preferences_metrics_dirty = true;
        }
        self.settings_open = false;
        self.settings_recording_action = None;
        self.space_modal.close();
        self.tab_rename_modal.close();
        if self.launcher.can_dismiss() {
            self.launcher.open = false;
        }
        self.state.history.close();
        self.peek.dismiss_if_unpinned();
        self.state.clear_text_focus();
    }

    pub(super) fn open_settings(&mut self) {
        self.close_overlays();
        self.settings_open = true;
        self.settings_recording_action = None;
        self.prefs_session.begin_edit();
    }

    fn save_saved_preferences_to_disk(&mut self) {
        let Some(path) = self.preferences_path.as_deref() else {
            return;
        };
        if let Err(err) = self.prefs_session.saved().save_to_path(path) {
            self.state.status_banner = Some(format!("Failed to save preferences.json: {err}"));
        }
    }

    fn apply_active_preferences(&mut self, window: &mut Window) {
        self.preferences_metrics_dirty = false;
        self.recompute_terminal_font_metrics(window);
        self.remeasure_all_panes_after_font_change();
    }

    fn preview_preference_change(
        &mut self,
        window: &mut Window,
        mutate: impl FnOnce(&mut AppPreferences),
    ) {
        self.prefs_session.update_draft(mutate);
        self.apply_active_preferences(window);
    }

    fn reset_preferences_draft(&mut self, window: &mut Window) {
        self.prefs_session.reset_draft_to_defaults();
        self.apply_active_preferences(window);
    }

    fn cancel_preferences_and_close(&mut self, window: &mut Window) {
        let _ = self.prefs_session.cancel();
        self.apply_active_preferences(window);
        self.settings_open = false;
        self.settings_recording_action = None;
    }

    fn save_preferences_and_close(&mut self, window: &mut Window) {
        let committed = self.prefs_session.commit();
        if let Some(path) = self.preferences_path.as_deref() {
            match committed.save_to_path(path) {
                Ok(()) => {
                    self.preferences_warning = None;
                    self.state.status_banner = Some("Preferences saved".to_owned());
                }
                Err(err) => {
                    self.state.status_banner =
                        Some(format!("Failed to save preferences.json: {err}"));
                }
            }
        } else {
            self.preferences_warning = None;
        }
        if (committed.font_size_px - DEFAULT_FONT_SIZE_PX).abs() > 0.01 {
            self.state
                .layout
                .set_terminal_font_size(Some(committed.font_size_px));
        } else {
            self.state.layout.set_terminal_font_size(None);
        }
        self.save_layout();
        self.apply_active_preferences(window);
        self.settings_open = false;
        self.settings_recording_action = None;
    }

    fn save_keymap(&mut self) {
        let Some(path) = self.keymap_path.as_deref() else {
            self.keymap_warning = None;
            return;
        };
        match self.keymap.save_to_path(path) {
            Ok(()) => {
                self.keymap_warning = None;
            }
            Err(err) => {
                self.state.status_banner = Some(format!("Failed to save keymap.json: {err}"));
            }
        }
    }

    fn set_action_binding(&mut self, action_id: &'static str, chord: Option<KeyChord>) {
        if let Err(err) = self.keymap.set_binding(action_id, chord) {
            self.state.status_banner = Some(err);
            return;
        }
        self.settings_recording_action = None;
        self.save_keymap();
    }

    fn reset_single_action_binding(&mut self, action_id: &'static str) {
        self.keymap.reset_action(action_id);
        self.settings_recording_action = None;
        self.save_keymap();
    }

    fn reset_all_keymaps(&mut self) {
        self.keymap.reset_to_defaults();
        self.settings_recording_action = None;
        self.save_keymap();
    }

    fn handle_settings_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let cmd = ks.modifiers.platform;
        let ctrl = ks.modifiers.control;
        let alt = ks.modifiers.alt;
        let shift = ks.modifiers.shift;

        if let Some(action_id) = self.settings_recording_action {
            if key == "escape" && !cmd && !ctrl && !alt && !shift {
                self.settings_recording_action = None;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if matches!(key, "backspace" | "delete") && !cmd && !ctrl && !alt && !shift {
                self.set_action_binding(action_id, None);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if let Some(chord) =
                KeyChord::from_gpui_keystroke(cmd, ctrl, alt, shift, key, ks.key_char.as_deref())
                && chord.is_valid_rebind_capture()
            {
                self.set_action_binding(action_id, Some(chord));
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if key == "escape" || (cmd && !ctrl && !alt && !shift && key.eq_ignore_ascii_case("w")) {
            self.cancel_preferences_and_close(window);
            self.focus_handle.focus(window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if self.settings_tab == SettingsTab::Shortcuts {
            if key == "backspace" && !cmd && !ctrl && !alt {
                self.settings_keymap_filter.pop();
                self.settings_keymap_scroll
                    .set_offset(point(px(0.0), px(0.0)));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !cmd && !ctrl && !alt {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.settings_keymap_filter.push_str(text);
                    self.settings_keymap_scroll
                        .set_offset(point(px(0.0), px(0.0)));
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
        }

        cx.stop_propagation();
    }

    fn toggle_inspector(&mut self) {
        self.state.layout.toggle_inspector();
        self.save_layout();
        if self.state.layout.inspector_open {
            self.request_inspector_refresh(true);
        }
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let palette = self.theme();
        let sidebar = self.state.layout.sidebar_visible;
        let inspector = self.state.layout.inspector_open;
        let compact = self.state.layout.compact_mode;
        let active_tab = self.settings_tab;
        let conflicts = self.keymap.conflicts();
        let conflicting_ids = self.keymap.conflicting_action_ids();
        let conflict_count = conflicts.len();
        let has_keymap_warning = self.keymap_warning.is_some();
        let has_prefs_warning = self.preferences_warning.is_some();
        let prefs_dirty = self.prefs_session.is_dirty();

        let appearance_tab_label = if has_prefs_warning {
            "Appearance (!)".to_owned()
        } else if prefs_dirty {
            "Appearance ·".to_owned()
        } else {
            "Appearance".to_owned()
        };

        let shortcuts_tab_label = if conflict_count > 0 {
            format!("Shortcuts ({conflict_count} conflict)")
        } else if has_keymap_warning {
            "Shortcuts (!)".to_owned()
        } else {
            "Shortcuts".to_owned()
        };

        let mut modal = div()
            .id("settings-modal")
            .debug_selector(|| "settings-modal".to_owned())
            .w(px(620.0))
            .max_w_full()
            .m_4()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .bg(rgb(palette.bg_elevated))
            .border_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.text_primary))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text_primary))
                            .child("Settings"),
                    )
                    .child(
                        button(chrome, "settings-close", "Close · Esc")
                            .text_color(rgb(palette.text_secondary))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.cancel_preferences_and_close(window);
                                view.focus_handle.focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(palette.border_subtle))
                    .child(
                        button(chrome, "settings-tab-workspace", "Workspace")
                            .text_color(rgb(if active_tab == SettingsTab::Workspace {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }))
                            .when(active_tab == SettingsTab::Workspace, |tab| {
                                tab.bg(rgb(palette.bg_active))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.settings_tab = SettingsTab::Workspace;
                                view.settings_recording_action = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button(chrome, "settings-tab-appearance", appearance_tab_label)
                            .text_color(rgb(if active_tab == SettingsTab::Appearance {
                                palette.accent
                            } else if has_prefs_warning {
                                palette.accent_amber
                            } else {
                                palette.text_secondary
                            }))
                            .when(active_tab == SettingsTab::Appearance, |tab| {
                                tab.bg(rgb(palette.bg_active))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.settings_tab = SettingsTab::Appearance;
                                view.settings_recording_action = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button(chrome, "settings-tab-shortcuts", shortcuts_tab_label)
                            .text_color(rgb(if active_tab == SettingsTab::Shortcuts {
                                palette.accent
                            } else if conflict_count > 0 || has_keymap_warning {
                                palette.accent_amber
                            } else {
                                palette.text_secondary
                            }))
                            .when(active_tab == SettingsTab::Shortcuts, |tab| {
                                tab.bg(rgb(palette.bg_active))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.settings_tab = SettingsTab::Shortcuts;
                                cx.notify();
                            })),
                    ),
            );

        match active_tab {
            SettingsTab::Workspace => {
                modal = modal
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette.text_muted))
                            .child("Workspace"),
                    )
                    .child(team_workspace::setting_row(
                        chrome,
                        "settings-sidebar",
                        "Show team sidebar",
                        sidebar,
                        cx,
                        |view| {
                            view.state.layout.sidebar_visible = !view.state.layout.sidebar_visible;
                        },
                    ))
                    .child(team_workspace::setting_row(
                        chrome,
                        "settings-inspector",
                        "Show agent inspector",
                        inspector,
                        cx,
                        |view| view.toggle_inspector(),
                    ))
                    .child(team_workspace::setting_row(
                        chrome,
                        "settings-compact",
                        "Compact controls",
                        compact,
                        cx,
                        |view| {
                            view.state.layout.compact_mode = !view.state.layout.compact_mode;
                        },
                    ));
                if let Some(warning) = &self.preferences_warning {
                    modal = modal.child(with_hit_target(
                        div()
                            .id("settings-prefs-warning-summary")
                            .debug_selector(|| "settings-prefs-warning-summary".to_owned())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(palette.bg_input))
                            .border_1()
                            .border_color(rgb(palette.accent_amber))
                            .text_xs()
                            .text_color(rgb(palette.accent_amber))
                            .child(warning.summary.clone()),
                        "settings-prefs-warning-summary",
                    ));
                }
                if let Some(warning) = &self.keymap_warning {
                    modal = modal.child(with_hit_target(
                        div()
                            .id("settings-keymap-warning-summary")
                            .debug_selector(|| "settings-keymap-warning-summary".to_owned())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(palette.bg_input))
                            .border_1()
                            .border_color(rgb(palette.accent_amber))
                            .text_xs()
                            .text_color(rgb(palette.accent_amber))
                            .child(warning.summary.clone()),
                        "settings-keymap-warning-summary",
                    ));
                }
            }
            SettingsTab::Appearance => {
                let draft = self.prefs_session.active().clone();
                let resolved_font = self.terminal_font_family.clone();

                if let Some(warning) = &self.preferences_warning {
                    let detail = warning.details.first().cloned().unwrap_or_else(|| {
                        "Safe defaults remain active until you save.".to_owned()
                    });
                    modal = modal.child(with_hit_target(
                        div()
                            .id("settings-prefs-warning")
                            .debug_selector(|| "settings-prefs-warning".to_owned())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(palette.bg_input))
                            .border_1()
                            .border_color(rgb(palette.accent_amber))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.accent_amber))
                                    .child(warning.summary.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.text_secondary))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(detail),
                            ),
                        "settings-prefs-warning",
                    ));
                }

                // Theme selector row
                let mut theme_row = div().flex().flex_wrap().items_center().gap_2();
                for preset in ThemePreset::ALL {
                    let selected = draft.theme_id == preset;
                    let swatch = preset.palette();
                    let btn_id = format!("settings-theme-{}", preset.id());
                    theme_row = theme_row.child(
                        button(
                            chrome,
                            btn_id,
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .size(px(10.0))
                                        .rounded_full()
                                        .bg(rgb(swatch.terminal_bg))
                                        .border_1()
                                        .border_color(rgb(swatch.accent)),
                                )
                                .child(preset.label()),
                        )
                        .border_1()
                        .border_color(rgb(if selected {
                            palette.accent
                        } else {
                            palette.border
                        }))
                        .bg(rgb(if selected {
                            palette.bg_active
                        } else {
                            palette.bg_input
                        }))
                        .text_color(rgb(if selected {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.preview_preference_change(window, |p| p.theme_id = preset);
                                cx.notify();
                            },
                        )),
                    );
                }

                // Font family presets row
                let mut font_row = div().flex().flex_wrap().items_center().gap_1();
                for (idx, &preset) in FONT_FAMILY_PRESETS.iter().enumerate() {
                    let selected = draft.font_family.eq_ignore_ascii_case(preset);
                    let short_label = match preset {
                        "JetBrainsMono Nerd Font Mono" => "JetBrainsMono NF",
                        other => other,
                    };
                    let target_family = preset.to_owned();
                    font_row = font_row.child(
                        button(chrome, format!("settings-font-preset-{idx}"), short_label)
                            .border_1()
                            .border_color(rgb(if selected {
                                palette.accent
                            } else {
                                palette.border
                            }))
                            .bg(rgb(if selected {
                                palette.bg_active
                            } else {
                                palette.bg_input
                            }))
                            .text_color(rgb(if selected {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let family = target_family.clone();
                                view.preview_preference_change(window, |p| p.font_family = family);
                                cx.notify();
                            })),
                    );
                }

                let stepper_row = |label: &'static str,
                                   value_text: String,
                                   dec_id: &'static str,
                                   inc_id: &'static str,
                                   on_dec: fn(&mut AppPreferences),
                                   on_inc: fn(&mut AppPreferences),
                                   cx: &mut Context<Self>| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(palette.bg_input))
                        .border_1()
                        .border_color(rgb(palette.border_subtle))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette.text_secondary))
                                .child(label),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    button(chrome, dec_id, "−")
                                        .border_1()
                                        .border_color(rgb(palette.border))
                                        .text_color(rgb(palette.text_primary))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.preview_preference_change(window, on_dec);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .w(px(66.0))
                                        .text_center()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette.text_primary))
                                        .child(value_text),
                                )
                                .child(
                                    button(chrome, inc_id, "+")
                                        .border_1()
                                        .border_color(rgb(palette.border))
                                        .text_color(rgb(palette.text_primary))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.preview_preference_change(window, on_inc);
                                            cx.notify();
                                        })),
                                ),
                        )
                };

                let toggle_chip = |id: &'static str,
                                   label: &'static str,
                                   checked: bool,
                                   mutate: fn(&mut AppPreferences),
                                   cx: &mut Context<Self>| {
                    button(
                        chrome,
                        id,
                        format!("{}  {}", if checked { "✓" } else { "○" }, label),
                    )
                    .border_1()
                    .border_color(rgb(if checked {
                        palette.accent
                    } else {
                        palette.border
                    }))
                    .bg(rgb(if checked {
                        palette.bg_active
                    } else {
                        palette.bg_input
                    }))
                    .text_color(rgb(if checked {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.preview_preference_change(window, mutate);
                        cx.notify();
                    }))
                };

                // Sound preset chips
                let mut sound_presets = div().flex().flex_wrap().items_center().gap_1();
                for preset in NotificationSound::ALL {
                    let selected = draft.sound_preset == preset;
                    let btn_id = format!("settings-sound-{}", preset.id());
                    sound_presets = sound_presets.child(
                        button(chrome, btn_id, preset.label())
                            .border_1()
                            .border_color(rgb(if selected {
                                palette.accent
                            } else {
                                palette.border
                            }))
                            .bg(rgb(if selected {
                                palette.bg_active
                            } else {
                                palette.bg_input
                            }))
                            .text_color(rgb(if selected {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.preview_preference_change(window, |p| {
                                    p.sound_preset = preset;
                                    p.sound_enabled = preset != NotificationSound::Off;
                                });
                                cx.notify();
                            })),
                    );
                }

                let body_max_h = if has_prefs_warning { 200.0 } else { 245.0 };
                let body = div()
                    .id("settings-appearance-body")
                    .debug_selector(|| "settings-appearance-body".to_owned())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .max_h(px(body_max_h))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_appearance_scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.text_muted))
                                    .child("Theme"),
                            )
                            .child(theme_row),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.text_muted))
                                            .child("Typography & Terminal Grid"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(palette.text_muted))
                                            .child(format!("Active font: {resolved_font}")),
                                    ),
                            )
                            .child(font_row)
                            .child(stepper_row(
                                "Font size (⌘+ / ⌘- / ⌘0)",
                                format!("{:.0} px", draft.font_size_px),
                                "settings-font-size-dec",
                                "settings-font-size-inc",
                                |p| p.font_size_px -= TERMINAL_FONT_ZOOM_STEP_PX,
                                |p| p.font_size_px += TERMINAL_FONT_ZOOM_STEP_PX,
                                cx,
                            ))
                            .child(stepper_row(
                                "Line height",
                                format!("{:.2}×", draft.line_height_multiplier),
                                "settings-line-height-dec",
                                "settings-line-height-inc",
                                |p| p.line_height_multiplier -= LINE_HEIGHT_STEP,
                                |p| p.line_height_multiplier += LINE_HEIGHT_STEP,
                                cx,
                            ))
                            .child(stepper_row(
                                "Character width scale",
                                format!("{:.2}×", draft.cell_width_scale),
                                "settings-cell-width-dec",
                                "settings-cell-width-inc",
                                |p| p.cell_width_scale -= CELL_WIDTH_STEP,
                                |p| p.cell_width_scale += CELL_WIDTH_STEP,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.text_muted))
                                    .child("Scroll & Input"),
                            )
                            .child(stepper_row(
                                "Scroll lines per wheel tick",
                                format!("{} lines", draft.scroll_lines_per_tick),
                                "settings-scroll-lines-dec",
                                "settings-scroll-lines-inc",
                                |p| {
                                    p.scroll_lines_per_tick =
                                        p.scroll_lines_per_tick.saturating_sub(1)
                                },
                                |p| {
                                    p.scroll_lines_per_tick =
                                        p.scroll_lines_per_tick.saturating_add(1)
                                },
                                cx,
                            ))
                            .child(div().flex().flex_wrap().gap_2().child(toggle_chip(
                                "settings-natural-scroll",
                                "Natural scroll direction",
                                draft.natural_scroll,
                                |p| p.natural_scroll = !p.natural_scroll,
                                cx,
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.text_muted))
                                    .child("Sound & Notifications"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(toggle_chip(
                                        "settings-sound-enabled",
                                        "Alert sound",
                                        draft.sound_enabled,
                                        |p| p.sound_enabled = !p.sound_enabled,
                                        cx,
                                    ))
                                    .child(sound_presets),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(toggle_chip(
                                        "settings-notify-enabled",
                                        "Desktop notifications",
                                        draft.notifications_enabled,
                                        |p| p.notifications_enabled = !p.notifications_enabled,
                                        cx,
                                    ))
                                    .child(toggle_chip(
                                        "settings-notify-needs-you",
                                        "On Needs You",
                                        draft.notify_on_needs_you,
                                        |p| p.notify_on_needs_you = !p.notify_on_needs_you,
                                        cx,
                                    ))
                                    .child(toggle_chip(
                                        "settings-notify-complete",
                                        "On Complete",
                                        draft.notify_on_complete,
                                        |p| p.notify_on_complete = !p.notify_on_complete,
                                        cx,
                                    ))
                                    .child(toggle_chip(
                                        "settings-notify-focused",
                                        "When focused",
                                        draft.notify_when_focused,
                                        |p| p.notify_when_focused = !p.notify_when_focused,
                                        cx,
                                    )),
                            ),
                    );

                let status_label = if prefs_dirty {
                    "Live preview active · unsaved"
                } else if has_prefs_warning {
                    "Save to repair preferences.json"
                } else {
                    "Live preview · saved"
                };

                let footer_bar = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(palette.border_subtle))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .child(
                                button(chrome, "settings-prefs-reset", "Reset Defaults")
                                    .border_1()
                                    .border_color(rgb(palette.border))
                                    .text_color(rgb(palette.text_secondary))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.reset_preferences_draft(window);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(rgb(if prefs_dirty || has_prefs_warning {
                                        palette.accent_amber
                                    } else {
                                        palette.text_muted
                                    }))
                                    .child(status_label),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button(chrome, "settings-prefs-cancel", "Cancel")
                                    .border_1()
                                    .border_color(rgb(palette.border))
                                    .text_color(rgb(palette.text_secondary))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.cancel_preferences_and_close(window);
                                        view.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button(chrome, "settings-prefs-save", "Save")
                                    .bg(rgb(palette.accent))
                                    .text_color(rgb(palette.cursor_fg))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.save_preferences_and_close(window);
                                        view.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    );

                modal = modal.child(body).child(footer_bar);
            }
            SettingsTab::Shortcuts => {
                if let Some(warning) = &self.keymap_warning {
                    let detail = warning
                        .details
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "Defaults remain active.".to_owned());
                    modal = modal.child(with_hit_target(
                        div()
                            .id("settings-keymap-warning")
                            .debug_selector(|| "settings-keymap-warning".to_owned())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.accent_amber))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.accent_amber))
                                    .child(warning.summary.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(chrome.text_secondary))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(detail),
                            ),
                        "settings-keymap-warning",
                    ));
                }

                if !conflicts.is_empty() {
                    let conflict_summary = conflicts
                        .iter()
                        .take(3)
                        .map(|c| {
                            let names: Vec<String> = c
                                .actions
                                .iter()
                                .map(|a| format!("{} ({})", a.title, a.context.label()))
                                .collect();
                            format!("{}: {}", c.chord.display_badge(), names.join(" vs "))
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    modal = modal.child(with_hit_target(
                        div()
                            .id("settings-keymap-conflicts")
                            .debug_selector(|| "settings-keymap-conflicts".to_owned())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.accent_red))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.accent_red))
                                    .child(format!(
                                        "Shortcut conflict detected ({} overlapping chord{})",
                                        conflicts.len(),
                                        if conflicts.len() == 1 { "" } else { "s" }
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(chrome.text_secondary))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(conflict_summary),
                            ),
                        "settings-keymap-conflicts",
                    ));
                }

                let filter_text = self.settings_keymap_filter.clone();
                modal = modal.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(with_hit_target(
                            div()
                                .id("settings-keymap-filter")
                                .debug_selector(|| "settings-keymap-filter".to_owned())
                                .flex_1()
                                .min_w(px(0.0))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgb(chrome.border))
                                .text_xs()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(rgb(if filter_text.is_empty() {
                                    chrome.text_muted
                                } else {
                                    chrome.text_primary
                                }))
                                .child(if filter_text.is_empty() {
                                    "Filter shortcuts by action, context, or key…".to_owned()
                                } else {
                                    format!("{filter_text}▏")
                                }),
                            "settings-keymap-filter",
                        ))
                        .child(
                            button(chrome, "settings-keymap-reset", "Reset Defaults")
                                .border_1()
                                .border_color(rgb(chrome.border))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.reset_all_keymaps();
                                    cx.notify();
                                })),
                        ),
                );

                let matching_specs =
                    ActionRegistry::search(&self.keymap, &self.settings_keymap_filter);
                let recording_action = self.settings_recording_action;
                let mut list = div()
                    .id("settings-keymap-list")
                    .debug_selector(|| "settings-keymap-list".to_owned())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_keymap_scroll);

                if matching_specs.is_empty() {
                    list = list.child(
                        div()
                            .p_2()
                            .text_xs()
                            .text_color(rgb(chrome.text_secondary))
                            .child("No shortcuts match this filter."),
                    );
                } else {
                    for spec in matching_specs {
                        let action_id = spec.id;
                        let is_recording = recording_action == Some(action_id);
                        let is_custom = self.keymap.is_customized(action_id);
                        let is_conflict = conflicting_ids.contains(action_id);
                        let badge = self.keymap.badge_for_action(spec.action);
                        let bind_label = if is_recording {
                            "Press keys…".to_owned()
                        } else {
                            badge.clone().unwrap_or_else(|| "Unbound".to_owned())
                        };
                        let detail_line = match spec.params_summary() {
                            Some(params) => {
                                format!("{} · {} ({params})", spec.id, spec.description)
                            }
                            None => format!("{} · {}", spec.id, spec.description),
                        };

                        let mut controls = div().flex_none().flex().items_center().gap_1().child(
                            button(
                                chrome,
                                format!("settings-shortcut-bind-{action_id}"),
                                bind_label,
                            )
                            .border_1()
                            .border_color(rgb(if is_recording {
                                chrome.accent
                            } else if is_conflict {
                                chrome.accent_red
                            } else {
                                chrome.border
                            }))
                            .text_color(rgb(if is_recording {
                                chrome.accent
                            } else if is_conflict {
                                chrome.accent_red
                            } else if badge.is_some() {
                                chrome.text_primary
                            } else {
                                chrome.text_muted
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.settings_recording_action =
                                        if view.settings_recording_action == Some(action_id) {
                                            None
                                        } else {
                                            Some(action_id)
                                        };
                                    cx.notify();
                                },
                            )),
                        );

                        if badge.is_some() && !is_recording {
                            controls = controls.child(
                                button(
                                    chrome,
                                    format!("settings-shortcut-unbind-{action_id}"),
                                    "×",
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.set_action_binding(action_id, None);
                                        cx.notify();
                                    },
                                )),
                            );
                        }

                        if is_custom && !is_recording {
                            controls = controls.child(
                                button(chrome, format!("settings-shortcut-reset-{action_id}"), "↺")
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.reset_single_action_binding(action_id);
                                        cx.notify();
                                    })),
                            );
                        }

                        let row = with_hit_target(
                            div()
                                .id(format!("settings-shortcut-row-{action_id}"))
                                .debug_selector(move || {
                                    format!("settings-shortcut-row-{action_id}")
                                })
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(if is_recording {
                                    chrome.bg_active
                                } else {
                                    chrome.bg_input
                                }))
                                .border_1()
                                .border_color(rgb(if is_conflict {
                                    chrome.accent_red
                                } else {
                                    chrome.border_subtle
                                }))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(chrome.text_primary))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .child(spec.title),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(rgb(chrome.bg_canvas))
                                                        .text_xs()
                                                        .text_color(rgb(chrome.text_muted))
                                                        .child(spec.context.label()),
                                                )
                                                .when(is_custom, |title_row| {
                                                    title_row.child(
                                                        div()
                                                            .flex_none()
                                                            .text_xs()
                                                            .text_color(rgb(chrome.accent))
                                                            .child("Custom"),
                                                    )
                                                })
                                                .when(is_conflict, |title_row| {
                                                    title_row.child(
                                                        div()
                                                            .flex_none()
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(chrome.accent_red))
                                                            .child("Conflict"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(chrome.text_secondary))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(detail_line),
                                        ),
                                )
                                .child(controls),
                            format!("settings-shortcut-row-{action_id}"),
                        );
                        list = list.child(row);
                    }
                }

                let footer = if self.settings_recording_action.is_some() {
                    "Press new shortcut chord · Backspace to unbind · Esc to cancel"
                } else {
                    "Click a shortcut badge to rebind · Type to filter · Esc to close"
                };

                modal = modal.child(list).child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child(footer),
                );
            }
        }

        with_hit_target(modal, "settings-modal")
    }

    fn toggle_history_drawer(&mut self) {
        if self.state.history.open {
            self.state.history.close();
        } else {
            self.close_overlays();
            self.state.history.open_drawer();
            self.state.history.loading = true;
            self.backend.send(BackendCommand::RefreshHistory);
        }
    }

    fn accept_snapshot(
        &mut self,
        pane_id: PaneId,
        session_id: &SessionId,
        bytes: &[u8],
        scrollback_lines: &[String],
    ) {
        if !note_live_pane(
            &mut self.state.live_panes,
            &self.state.layout,
            pane_id,
            session_id.as_str(),
        ) {
            return;
        }
        self.clear_pane_interaction(pane_id);
        let rt = self.pane_runtime_mut(pane_id);
        rt.pending_attach = None;
        rt.grid.reset();
        rt.grid.feed(bytes);
        if rt.grid.alternate_screen() {
            rt.scroll_handle.set_offset(point(px(0.0), px(0.0)));
            rt.follow_tail = true;
        } else {
            rt.grid.seed_scrollback_prefix(scrollback_lines);
            rt.follow_tail = true;
            rt.scroll_handle.scroll_to_bottom();
        }
    }

    fn clear_pane_interaction(&mut self, pane_id: PaneId) {
        if let Some(rt) = self.panes.get_mut(&pane_id) {
            rt.selection = None;
            rt.wheel_accum_y = 0.0;
        }
        if self.selecting_pane == Some(pane_id) {
            self.selecting_pane = None;
        }
    }

    fn has_non_empty_selection(&self, pane_id: PaneId) -> bool {
        self.panes
            .get(&pane_id)
            .and_then(|rt| rt.selection)
            .is_some_and(|sel| !sel.is_empty())
    }

    fn pane_cell_from_window_pos(
        &self,
        pane_id: PaneId,
        pos: gpui::Point<gpui::Pixels>,
        round_col: bool,
    ) -> TermCellPos {
        let Some(rt) = self.panes.get(&pane_id) else {
            return TermCellPos { line: 0, col: 0 };
        };
        let bounds = rt.scroll_handle.bounds();
        let local_x = (pos.x - bounds.origin.x).as_f32()
            + if round_col {
                self.terminal_char_width * 0.5
            } else {
                0.0
            };
        let local_y = (pos.y - bounds.origin.y).as_f32();
        let offset_y = rt.scroll_handle.offset().y.as_f32();
        let line_count = rt.grid.rendered_line_count();
        pixel_to_cell(
            local_x,
            local_y,
            TERMINAL_PADDING_PX,
            self.terminal_char_width,
            self.terminal_line_height,
            offset_y,
            line_count,
        )
    }

    fn copy_pane_selection(&mut self, pane_id: PaneId, cx: &mut Context<Self>) -> bool {
        let Some(rt) = self.panes.get(&pane_id) else {
            return false;
        };
        let Some(sel) = rt.selection else {
            return false;
        };
        if sel.is_empty() {
            return false;
        }
        let rendered = rt.grid.rendered_lines();
        let text = extract_selected_text(&rendered, &sel);
        if text.is_empty() {
            return false;
        }
        let char_count = text.chars().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.state.status_banner = Some(format!("Copied {char_count} chars"));
        true
    }

    fn select_all_in_pane(&mut self, pane_id: PaneId) -> bool {
        let Some(rt) = self.panes.get_mut(&pane_id) else {
            return false;
        };
        let line_count = rt.grid.rendered_line_count();
        if line_count == 0 {
            return false;
        }
        rt.selection = Some(TermSelection {
            anchor: TermCellPos { line: 0, col: 0 },
            focus: TermCellPos {
                line: line_count - 1,
                col: 0,
            },
            mode: SelectionMode::Line,
        });
        true
    }

    fn handle_terminal_scroll(
        &mut self,
        pane_id: PaneId,
        event: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        if self.pending_media_paste.is_some() {
            cx.stop_propagation();
            return;
        }
        let expected = self.state.layout.session_for_pane(pane_id);
        let can_send = expected.is_some()
            && self.state.live_panes.get(&pane_id).map(String::as_str) == expected;
        let prefs = self.prefs_session.active();
        let scroll_lines = prefs.scroll_lines_per_tick;
        let natural_scroll = prefs.natural_scroll;
        let line_h = self.terminal_line_height;
        let char_w = self.terminal_char_width;
        let Some(rt) = self.panes.get_mut(&pane_id) else {
            return;
        };
        // In GPUI 0.3.0 (`div.rs`), `scroll_offset.y += delta_y` where `0.0` is the top
        // (earlier lines) and `-max_y` is the bottom (latest lines), so `dy > 0.0` scrolls UP
        // and `dy < 0.0` scrolls DOWN.
        let raw_dy = event.delta.pixel_delta(px(line_h)).y.as_f32();
        let dy = adjust_scroll_delta_y(raw_dy, scroll_lines, natural_scroll);

        if can_send && rt.grid.wants_pty_wheel() {
            if (dy > 0.0 && rt.wheel_accum_y < 0.0) || (dy < 0.0 && rt.wheel_accum_y > 0.0) {
                rt.wheel_accum_y = 0.0;
            }
            rt.wheel_accum_y += dy;

            let step = line_h;
            let raw_ticks = (rt.wheel_accum_y.abs() / step).floor() as usize;
            if raw_ticks > 0 {
                let scroll_up = rt.wheel_accum_y > 0.0;
                let consumed = raw_ticks as f32 * step;
                if scroll_up {
                    rt.wheel_accum_y -= consumed;
                } else {
                    rt.wheel_accum_y += consumed;
                }
                let ticks = raw_ticks.min(usize::from(scroll_lines).max(6));
                let bounds = rt.scroll_handle.bounds();
                let local_x = (event.position.x - bounds.origin.x).as_f32();
                let local_y = (event.position.y - bounds.origin.y).as_f32();
                let (cols, rows) = rt.grid.size();
                let col_0 = ((local_x - TERMINAL_PADDING_PX).max(0.0) / char_w).floor() as u16;
                let row_0 = ((local_y - TERMINAL_PADDING_PX).max(0.0) / line_h).floor() as u16;
                let col_1 = col_0.min(cols.saturating_sub(1)).saturating_add(1);
                let row_1 = row_0.min(rows.saturating_sub(1)).saturating_add(1);
                if let Some(bytes) = encode_mouse_wheel(
                    rt.grid.mouse_protocol_mode(),
                    rt.grid.mouse_protocol_encoding(),
                    rt.grid.alternate_screen(),
                    rt.grid.application_cursor(),
                    scroll_up,
                    col_1,
                    row_1,
                    ticks,
                ) {
                    self.backend
                        .send(BackendCommand::SendRawInput { pane_id, bytes });
                }
            }
            cx.stop_propagation();
            return;
        }

        let max_y = rt.scroll_handle.max_offset().y.as_f32().max(0.0);
        let extra_dy = dy - raw_dy;
        if extra_dy.abs() > 0.01 && max_y > 0.5 {
            let cur = rt.scroll_handle.offset();
            let next_y = (cur.y.as_f32() + extra_dy).clamp(-max_y, 0.0);
            rt.scroll_handle.set_offset(point(cur.x, px(next_y)));
        }
        let offset_y = rt.scroll_handle.offset().y.as_f32();
        let at_bottom = if dy > 0.0 && max_y > 0.5 && offset_y > -max_y + 0.5 {
            false
        } else {
            is_scrolled_to_bottom(offset_y, max_y)
        };
        rt.follow_tail = at_bottom;
        cx.notify();
    }

    fn handle_terminal_mouse_down(
        &mut self,
        pane_id: PaneId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.layout.contains_pane(pane_id) {
            return;
        }
        self.focus_handle.focus(window, cx);
        self.state.clear_text_focus();
        self.state.layout.focus_pane(pane_id);
        self.save_layout();
        self.request_inspector_refresh(false);

        // Cmd+Click opens detected URLs, local `file:line`, or session addresses (`t1`, `local:t2`).
        if event.modifiers.platform && event.click_count == 1 {
            let cell = self.pane_cell_from_window_pos(pane_id, event.position, false);
            let detected = self.panes.get(&pane_id).and_then(|rt| {
                let lines = rt.grid.rendered_lines();
                lines
                    .get(cell.line)
                    .and_then(|line| link_at_column(line, cell.col))
            });
            if let Some(link) = detected {
                if !matches!(link.kind, LinkKind::SessionAddress { .. }) {
                    self.peek.dismiss_if_unpinned();
                }
                let cwd = self
                    .state
                    .layout
                    .session_for_pane(pane_id)
                    .and_then(|sid| self.state.session_by_id(sid))
                    .map(|s| s.cwd.clone());
                self.open_detected_link(&link, cwd.as_deref());
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        self.peek.dismiss_if_unpinned();

        let mode = match event.click_count {
            0 | 1 => SelectionMode::Char,
            2 => SelectionMode::Word,
            _ => SelectionMode::Line,
        };
        let cell = self.pane_cell_from_window_pos(
            pane_id,
            event.position,
            matches!(mode, SelectionMode::Char),
        );
        self.pane_runtime_mut(pane_id).selection = Some(TermSelection {
            anchor: cell,
            focus: cell,
            mode,
        });
        self.selecting_pane = Some(pane_id);
        cx.notify();
    }

    fn handle_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(from_idx) = self.dragging_tab {
            if event.pressed_button != Some(MouseButton::Left) {
                self.dragging_tab = None;
                self.save_layout();
                cx.notify();
                return;
            }
            let target_idx = {
                let map = self.tab_bounds.borrow();
                map.iter()
                    .find(|(_, bounds)| {
                        event.position.x >= bounds.origin.x
                            && event.position.x <= bounds.origin.x + bounds.size.width
                    })
                    .map(|(&idx, _)| idx)
            };
            if let Some(to_idx) = target_idx
                && to_idx != from_idx
                && self.state.layout.reorder_tab(from_idx, to_idx)
            {
                self.dragging_tab = Some(to_idx);
                cx.notify();
            }
            return;
        }

        if let Some(drag) = self.dragging_split.clone() {
            if event.pressed_button != Some(MouseButton::Left) {
                self.dragging_split = None;
                self.save_layout();
                cx.notify();
                return;
            }
            let bounds = self.split_bounds.borrow().get(&drag.path).copied();
            if let Some(bounds) = bounds {
                let raw_ratio = match drag.axis {
                    SplitAxis::Horizontal => {
                        let width = bounds.size.width.as_f32();
                        if width > 1.0 {
                            (event.position.x - bounds.origin.x).as_f32() / width
                        } else {
                            DEFAULT_SPLIT_RATIO
                        }
                    }
                    SplitAxis::Vertical => {
                        let height = bounds.size.height.as_f32();
                        if height > 1.0 {
                            (event.position.y - bounds.origin.y).as_f32() / height
                        } else {
                            DEFAULT_SPLIT_RATIO
                        }
                    }
                };
                if self.state.layout.set_split_ratio(&drag.path, raw_ratio) {
                    cx.notify();
                }
            }
            return;
        }

        let Some(pane_id) = self.selecting_pane else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting_pane = None;
            if let Some(rt) = self.panes.get_mut(&pane_id)
                && rt.selection.is_some_and(|sel| sel.is_empty())
            {
                rt.selection = None;
            }
            cx.notify();
            return;
        }
        let current_sel = self.panes.get(&pane_id).and_then(|rt| rt.selection);
        if let Some(mut sel) = current_sel {
            let next_focus = self.pane_cell_from_window_pos(
                pane_id,
                event.position,
                matches!(sel.mode, SelectionMode::Char),
            );
            if sel.focus != next_focus {
                sel.focus = next_focus;
                if let Some(rt) = self.panes.get_mut(&pane_id) {
                    rt.selection = Some(sel);
                }
                cx.notify();
            }
        }
    }

    fn handle_root_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dragging_tab.take().is_some() {
            self.save_layout();
            cx.notify();
            return;
        }
        if self.dragging_split.take().is_some() {
            self.save_layout();
            cx.notify();
            return;
        }
        let Some(pane_id) = self.selecting_pane.take() else {
            return;
        };
        if let Some(rt) = self.panes.get_mut(&pane_id)
            && rt.selection.is_some_and(|sel| sel.is_empty())
        {
            rt.selection = None;
        }
        cx.notify();
    }

    fn snap_pane_to_bottom(&mut self, pane_id: PaneId) -> bool {
        let Some(rt) = self.panes.get_mut(&pane_id) else {
            return false;
        };
        let changed = !rt.follow_tail;
        rt.follow_tail = true;
        rt.scroll_handle.scroll_to_bottom();
        changed
    }

    fn scroll_pane_by_page(&mut self, pane_id: PaneId, direction_up: bool) {
        let line_h = self.terminal_line_height;
        let Some(rt) = self.panes.get_mut(&pane_id) else {
            return;
        };
        let page_rows = f32::from(rt.measured.1.saturating_sub(2).max(1));
        let page_px = page_rows * line_h;
        let max_y = rt.scroll_handle.max_offset().y.as_f32().max(0.0);
        let cur = rt.scroll_handle.offset();
        let delta = if direction_up { page_px } else { -page_px };
        let next_y = (cur.y.as_f32() + delta).clamp(-max_y, 0.0);
        rt.scroll_handle.set_offset(point(cur.x, px(next_y)));
        rt.follow_tail = is_scrolled_to_bottom(next_y, max_y);
    }

    fn scroll_pane_to_line(&mut self, pane_id: PaneId, line_idx: usize) {
        let line_h = self.terminal_line_height;
        let Some(rt) = self.panes.get_mut(&pane_id) else {
            return;
        };
        let viewport_h = rt.scroll_handle.bounds().size.height.as_f32();
        let max_y = rt.scroll_handle.max_offset().y.as_f32().max(0.0);
        let target_y = compute_scroll_offset_for_line(
            line_idx,
            line_h,
            TERMINAL_PADDING_PX,
            viewport_h,
            max_y,
        );
        let cur_x = rt.scroll_handle.offset().x;
        rt.scroll_handle.set_offset(point(cur_x, px(target_y)));
        rt.follow_tail = is_scrolled_to_bottom(target_y, max_y);
    }

    fn apply_measured_size(&mut self, pane_id: PaneId, width_px: f32, height_px: f32) -> bool {
        if !self.state.layout.contains_pane(pane_id) {
            return false;
        }
        let char_w = self.terminal_char_width;
        let line_h = self.terminal_line_height;
        let rt_viewport = self.pane_runtime_mut(pane_id);
        rt_viewport.last_viewport_px = Some((width_px, height_px));
        let Some((cols, rows)) =
            fit_terminal_cells_with_metrics(width_px, height_px, char_w, line_h)
        else {
            return false;
        };
        let rt = self.pane_runtime_mut(pane_id);
        if rt.measured == (cols, rows) {
            return false;
        }
        rt.measured = (cols, rows);
        rt.grid.resize(cols, rows);
        let follow = rt.follow_tail;
        if follow {
            rt.scroll_handle.scroll_to_bottom();
        }
        self.backend.send(BackendCommand::Resize {
            pane_id,
            cols,
            rows,
        });
        true
    }

    fn recompute_terminal_font_metrics(&mut self, window: &mut Window) {
        let active = self.prefs_session.active().clone();
        let env_font_override = std::env::var(ENV_WELLS_FONT_FAMILY).ok();
        let effective_font = active.effective_font_override(env_font_override.as_deref());
        let (primary_font, fallback_fonts) =
            select_terminal_fonts(&self.available_fonts, effective_font);
        self.terminal_font_family = SharedString::from(primary_font);
        self.terminal_font_fallbacks = FontFallbacks::from_fonts(fallback_fonts);

        let font_size = clamp_terminal_font_size(active.font_size_px);
        let (fallback_char_width, line_height) = terminal_metrics_for_preferences(
            font_size,
            active.line_height_multiplier,
            active.cell_width_scale,
        );
        let mut mono_font = font(self.terminal_font_family.clone());
        mono_font.fallbacks = Some(self.terminal_font_fallbacks.clone());
        let mono_font_id = window.text_system().resolve_font(&mono_font);
        let measured_w = window
            .text_system()
            .ch_advance(mono_font_id, px(font_size))
            .ok()
            .map(|width| width.as_f32())
            .filter(|width| width.is_finite() && (4.0..=32.0).contains(width))
            .map(|base| (base * active.cell_width_scale).clamp(4.0, 48.0))
            .unwrap_or(fallback_char_width);
        self.terminal_font_size = font_size;
        self.terminal_char_width = measured_w;
        self.terminal_line_height = line_height;
    }

    fn remeasure_all_panes_after_font_change(&mut self) {
        let pane_viewports: Vec<(PaneId, f32, f32)> = self
            .panes
            .iter()
            .filter_map(|(&pane_id, rt)| {
                let (w, h) = rt.last_viewport_px?;
                Some((pane_id, w, h))
            })
            .collect();
        for (pane_id, width_px, height_px) in pane_viewports {
            self.apply_measured_size(pane_id, width_px, height_px);
        }
    }

    pub(super) fn zoom_terminal_font_by(&mut self, delta_px: f32, window: &mut Window) {
        let next = clamp_terminal_font_size(self.prefs_session.saved().font_size_px + delta_px);
        self.state.layout.set_terminal_font_size(Some(next));
        self.prefs_session.update_saved(|p| p.font_size_px = next);
        self.save_layout();
        if self.preferences_warning.is_none() {
            self.save_saved_preferences_to_disk();
        }
        self.apply_active_preferences(window);
        self.state.status_banner = Some(format!("Font size: {next:.0}px"));
    }

    pub(super) fn reset_terminal_font_size(&mut self, window: &mut Window) {
        let reset = self.state.layout.reset_terminal_font_size();
        self.prefs_session.update_saved(|p| p.font_size_px = reset);
        self.save_layout();
        if self.preferences_warning.is_none() {
            self.save_saved_preferences_to_disk();
        }
        self.apply_active_preferences(window);
        self.state.status_banner = Some(format!("Font size reset: {reset:.0}px"));
    }

    pub(super) fn open_terminal_search(&mut self) {
        self.show_terminal();
        self.term_search.open_bar();
        self.recompute_terminal_search(true, true);
    }

    fn close_terminal_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term_search.close_bar();
        self.ime.unmark();
        self.focus_handle.focus(window, cx);
    }

    fn recompute_terminal_search(&mut self, reset_current: bool, scroll_to_current: bool) {
        let pane_id = self.state.layout.focused_pane_id();
        let lines = self
            .panes
            .get(&pane_id)
            .map(|rt| rt.grid.rendered_lines())
            .unwrap_or_default();
        self.term_search.recompute(&lines, reset_current);
        if scroll_to_current && let Some(hit) = self.term_search.current_match() {
            self.scroll_pane_to_line(pane_id, hit.line);
        }
    }

    fn next_terminal_search_match(&mut self) {
        let pane_id = self.state.layout.focused_pane_id();
        if let Some(hit) = self.term_search.next_match() {
            self.scroll_pane_to_line(pane_id, hit.line);
        }
    }

    fn prev_terminal_search_match(&mut self) {
        let pane_id = self.state.layout.focused_pane_id();
        if let Some(hit) = self.term_search.prev_match() {
            self.scroll_pane_to_line(pane_id, hit.line);
        }
    }

    fn toggle_terminal_search_case(&mut self) {
        self.term_search.case_sensitive = !self.term_search.case_sensitive;
        self.recompute_terminal_search(true, true);
    }

    pub(super) fn clear_focused_terminal(&mut self) {
        let pane_id = self.state.layout.focused_pane_id();
        if let Some(rt) = self.panes.get_mut(&pane_id) {
            rt.grid.clear_scrollback_and_screen();
            rt.selection = None;
            rt.follow_tail = true;
            rt.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        }
        if self.term_search.open {
            self.recompute_terminal_search(true, false);
        }
        self.state.status_banner = Some("Cleared terminal scrollback".to_owned());
    }

    fn open_detected_link(&mut self, link: &DetectedLink, session_cwd: Option<&str>) {
        if matches!(link.kind, LinkKind::SessionAddress { .. }) {
            self.jump_to_session_address(&link.text);
            return;
        }
        let target = resolve_link_target(link, session_cwd);
        self.state.status_banner = Some(format!("Opened {}", link.text));
        #[cfg(test)]
        {
            self.opened_links.borrow_mut().push(target);
        }
        #[cfg(not(test))]
        {
            let _ = std::process::Command::new("open").arg(&target).spawn();
        }
    }

    pub(super) fn send_kill_session(&mut self, target: String) {
        #[cfg(test)]
        self.sent_kill_targets.borrow_mut().push(target.clone());
        self.backend.send(BackendCommand::Kill { target });
    }

    fn send_raw_input(&mut self, pane_id: PaneId, bytes: Vec<u8>) {
        #[cfg(test)]
        self.sent_raw_inputs
            .borrow_mut()
            .push((pane_id, bytes.clone()));
        self.backend
            .send(BackendCommand::SendRawInput { pane_id, bytes });
    }

    fn space_machine_for_pane(&self, pane_id: PaneId) -> Option<&str> {
        self.state
            .layout
            .space_for_pane(pane_id)
            .and_then(|idx| self.state.layout.spaces.get(idx))
            .and_then(|space| space.machine.as_deref())
    }

    fn discard_pending_media_paste(&mut self) {
        if let Some(pending) = self.pending_media_paste.take() {
            let staged_paths = pending.staged_temp_paths();
            if !staged_paths.is_empty() {
                self.media_staging.remove_staged(&staged_paths);
            }
        }
    }

    fn stage_files_for_pane(
        &mut self,
        pane_id: PaneId,
        paths: &[PathBuf],
        source: MediaPasteSource,
    ) {
        self.discard_pending_media_paste();
        self.media_paste_notice = None;
        self.state.clear_text_focus();
        self.state.layout.focus_pane(pane_id);

        let session = self
            .state
            .layout
            .session_for_pane(pane_id)
            .and_then(|id| self.state.session_by_id(id));
        let space_machine = self.space_machine_for_pane(pane_id);

        let target = match check_media_paste_target(pane_id, session, space_machine) {
            Ok(target) => target,
            Err(err) => {
                self.media_paste_notice = Some(MediaPasteNotice::from_error(Some(pane_id), err));
                return;
            }
        };

        match PendingMediaPaste::from_paths(target, paths, source) {
            Ok(pending) => {
                self.pending_media_paste = Some(pending);
            }
            Err(err) => {
                self.media_paste_notice = Some(MediaPasteNotice::from_error(Some(pane_id), err));
            }
        }
    }

    fn stage_clipboard_image_for_pane(
        &mut self,
        pane_id: PaneId,
        bytes: &[u8],
        format: PastedImageFormat,
    ) {
        self.discard_pending_media_paste();
        self.media_paste_notice = None;
        self.state.clear_text_focus();
        self.state.layout.focus_pane(pane_id);

        let session = self
            .state
            .layout
            .session_for_pane(pane_id)
            .and_then(|id| self.state.session_by_id(id));
        let space_machine = self.space_machine_for_pane(pane_id);

        let target = match check_media_paste_target(pane_id, session, space_machine) {
            Ok(target) => target,
            Err(err) => {
                self.media_paste_notice = Some(MediaPasteNotice::from_error(Some(pane_id), err));
                return;
            }
        };

        let staged = match self.media_staging.stage_image_with_limit(
            bytes,
            format,
            self.media_max_image_bytes,
        ) {
            Ok(staged) => staged,
            Err(err) => {
                self.media_paste_notice = Some(MediaPasteNotice::from_error(Some(pane_id), err));
                return;
            }
        };

        match PendingMediaPaste::from_staged_image(target, &staged) {
            Ok(pending) => {
                self.pending_media_paste = Some(pending);
            }
            Err(err) => {
                self.media_staging
                    .remove_staged(std::slice::from_ref(&staged.path));
                self.media_paste_notice = Some(MediaPasteNotice::from_error(Some(pane_id), err));
            }
        }
    }

    fn confirm_media_paste(&mut self) {
        let Some(pending) = self.pending_media_paste.take() else {
            return;
        };
        let pane_id = pending.target.pane_id;
        let bound_matches =
            self.state.layout.session_for_pane(pane_id) == Some(pending.target.session_id.as_str());
        let still_running = self
            .state
            .session_by_id(&pending.target.session_id)
            .is_some_and(|session| !session.process.is_exited());
        if !bound_matches || !still_running {
            let staged_paths = pending.staged_temp_paths();
            if !staged_paths.is_empty() {
                self.media_staging.remove_staged(&staged_paths);
            }
            self.media_paste_notice = Some(MediaPasteNotice::from_error(
                Some(pane_id),
                MediaPasteError::NoTargetSession,
            ));
            return;
        }

        if let Some(rt) = self.panes.get_mut(&pane_id) {
            rt.selection = None;
        }
        self.snap_pane_to_bottom(pane_id);
        let bracketed = self
            .panes
            .get(&pane_id)
            .is_some_and(|rt| rt.grid.bracketed_paste());
        let bytes = pending.encode_for_pty(bracketed);
        self.send_raw_input(pane_id, bytes);
        self.state.status_banner = Some(pending.confirmed_status_message());
    }

    fn cancel_media_paste(&mut self) {
        if self.pending_media_paste.is_some() {
            self.discard_pending_media_paste();
            self.state.status_banner = Some("Cancelled media paste".to_owned());
        }
    }

    fn dismiss_media_paste_notice(&mut self) {
        self.media_paste_notice = None;
    }

    fn handle_media_paste_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let cmd = ks.modifiers.platform;
        let ctrl = ks.modifiers.control;
        let alt = ks.modifiers.alt;

        if self.pending_media_paste.is_some() {
            if !cmd && !ctrl && !alt {
                match key.to_ascii_lowercase().as_str() {
                    "enter" | "return" => {
                        self.confirm_media_paste();
                        cx.stop_propagation();
                        cx.notify();
                        return true;
                    }
                    "escape" => {
                        self.cancel_media_paste();
                        cx.stop_propagation();
                        cx.notify();
                        return true;
                    }
                    _ => {}
                }
            }
            cx.stop_propagation();
            return true;
        }

        if self.media_paste_notice.is_some()
            && !cmd
            && !ctrl
            && !alt
            && key.eq_ignore_ascii_case("escape")
        {
            self.dismiss_media_paste_notice();
            cx.stop_propagation();
            cx.notify();
            return true;
        }

        false
    }

    fn commit_ime_text(&mut self, text: &str) {
        if text.is_empty() || self.pending_media_paste.is_some() {
            return;
        }
        let single_line = text.replace(['\r', '\n'], " ");
        if self.space_modal.open {
            self.space_modal.insert(&single_line);
            return;
        }
        if self.tab_rename_modal.open {
            self.tab_rename_modal.insert(&single_line);
            return;
        }
        if self.launcher.open {
            self.launcher_edit(Some(&single_line));
            return;
        }
        if self.palette.open {
            self.palette.insert(&single_line);
            return;
        }
        if self.term_search.open {
            self.term_search.query.push_str(&single_line);
            self.recompute_terminal_search(true, true);
            return;
        }
        if self.state.history.open {
            self.state.history.push_str(&single_line);
            return;
        }
        if self.state.banner_reply_focused {
            self.state.banner_reply_draft.push_str(&single_line);
            return;
        }
        if self.state.quick_reply_focused {
            self.state.quick_reply.push_str(&single_line);
            return;
        }
        if let Some(pane_id) = terminal_input_target(&self.state, &self.surface) {
            if let Some(rt) = self.panes.get_mut(&pane_id) {
                rt.selection = None;
            }
            self.snap_pane_to_bottom(pane_id);
            self.backend.send(BackendCommand::SendRawInput {
                pane_id,
                bytes: text.as_bytes().to_vec(),
            });
        }
    }

    fn handle_terminal_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.term_search.open {
            return false;
        }
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let key_char = ks.key_char.as_deref();
        let cmd = ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let ctrl = ks.modifiers.control;
        let alt = ks.modifiers.alt;

        // Allow font zoom shortcuts while search bar is open.
        if cmd && !ctrl && !alt {
            match key.to_ascii_lowercase().as_str() {
                "f" if shift => {
                    cx.stop_propagation();
                    return true;
                }
                "=" | "+" => {
                    self.zoom_terminal_font_by(TERMINAL_FONT_ZOOM_STEP_PX, window);
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
                "-" if !shift => {
                    self.zoom_terminal_font_by(-TERMINAL_FONT_ZOOM_STEP_PX, window);
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
                "0" if !shift => {
                    self.reset_terminal_font_size(window);
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
                "v" if !shift => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let single_line = text.replace(['\r', '\n'], " ");
                        self.term_search.query.push_str(&single_line);
                        self.recompute_terminal_search(true, true);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
                "backspace" if !shift => {
                    self.term_search.query.clear();
                    self.recompute_terminal_search(true, false);
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
                _ => {
                    cx.stop_propagation();
                    return true;
                }
            }
        }

        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                self.close_terminal_search(window, cx);
            }
            "enter" | "return" => {
                if shift {
                    self.prev_terminal_search_match();
                } else {
                    self.next_terminal_search_match();
                }
            }
            "backspace" => {
                self.term_search.query.pop();
                self.recompute_terminal_search(true, true);
            }
            "space" => {
                self.term_search.query.push(' ');
                self.recompute_terminal_search(true, true);
            }
            _ => {
                if !ctrl
                    && !alt
                    && let Some(ch) = key_char
                    && !ch.is_empty()
                    && !ch.chars().all(char::is_control)
                {
                    self.term_search.query.push_str(ch);
                    self.recompute_terminal_search(true, true);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn submit_quick_reply(&mut self) {
        let text = self.state.quick_reply.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(target) = self.state.layout.active_session_id().map(str::to_owned) else {
            self.state.status_banner = Some("Select a running session before sending".to_owned());
            return;
        };
        self.state.quick_reply.clear();
        self.state.mark_session_read(&target);
        let is_blocked = self
            .state
            .session_by_id(&target)
            .is_some_and(|s| !s.process.is_exited() && s.status.state == AgentState::Blocked);
        if is_blocked {
            self.backend.send(BackendCommand::QuickReply {
                target,
                text,
                no_enter: false,
            });
        } else {
            self.backend.send(BackendCommand::SendText { target, text });
        }
    }

    fn submit_banner_quick_reply(&mut self) {
        let text = self.state.banner_reply_draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(item) = self.state.active_needs_you_item() else {
            self.state.banner_reply_draft.clear();
            self.state.banner_reply_focused = false;
            return;
        };
        self.state.banner_reply_draft.clear();
        self.state.banner_reply_focused = false;
        self.state.mark_session_read(&item.session_id);
        self.backend.send(BackendCommand::QuickReply {
            target: item.session_id,
            text,
            no_enter: false,
        });
    }

    pub(super) fn dispatch_shortcut_action(
        &mut self,
        action: ShortcutAction,
        from_palette: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let terminal_ready =
            from_palette || (self.surface.is_terminal() && !self.state.history.open);
        match action {
            ShortcutAction::OpenSettings => self.open_settings(),
            ShortcutAction::Hide => cx.hide(),
            ShortcutAction::HideOthers => cx.hide_other_apps(),
            ShortcutAction::OpenPalette => self.toggle_palette(),
            ShortcutAction::OpenActionPalette => self.toggle_action_palette(),
            ShortcutAction::ToggleAgents => self.toggle_agents_panel(),
            ShortcutAction::JumpToNeedsYou => self.jump_to_needs_you(),
            ShortcutAction::ToggleSidebar => {
                self.state.layout.sidebar_visible = !self.state.layout.sidebar_visible;
                self.save_layout();
            }
            ShortcutAction::ToggleHistory => self.toggle_history_drawer(),
            ShortcutAction::ToggleInspector if from_palette || self.surface.is_terminal() => {
                self.toggle_inspector();
            }
            ShortcutAction::TogglePeek => self.toggle_peek(),
            ShortcutAction::ParkSession => self.park_focused_session(),
            ShortcutAction::Refresh => {
                self.backend.send(BackendCommand::Refresh);
                self.backend.send(BackendCommand::RefreshHistory);
                self.request_inspector_refresh(true);
                self.state.status_banner = Some("Refreshing sessions & history...".to_owned());
            }
            ShortcutAction::NewSpace => self.open_create_space_modal(),
            ShortcutAction::NewSession => self.open_launcher(None),
            ShortcutAction::NewTab => self.open_new_tab(),
            ShortcutAction::NewClaudeTab => self.open_new_tab_command(vec!["claude".to_owned()]),
            ShortcutAction::SplitRight if from_palette || self.surface.is_terminal() => {
                if from_palette {
                    self.show_terminal();
                }
                self.split_focused_pane(SplitAxis::Horizontal);
            }
            ShortcutAction::SplitDown if from_palette || self.surface.is_terminal() => {
                if from_palette {
                    self.show_terminal();
                }
                self.split_focused_pane(SplitAxis::Vertical);
            }
            ShortcutAction::ToggleZoomPane if from_palette || self.surface.is_terminal() => {
                self.toggle_zoom_focused_pane();
            }
            ShortcutAction::EqualizeSplits if from_palette || self.surface.is_terminal() => {
                self.equalize_active_splits();
            }
            ShortcutAction::GrowSplit if from_palette || self.surface.is_terminal() => {
                self.adjust_focused_split_ratio(true);
            }
            ShortcutAction::ShrinkSplit if from_palette || self.surface.is_terminal() => {
                self.adjust_focused_split_ratio(false);
            }
            ShortcutAction::SwapLeft if from_palette || self.surface.is_terminal() => {
                self.swap_focused_pane(NavDirection::Left);
            }
            ShortcutAction::SwapRight if from_palette || self.surface.is_terminal() => {
                self.swap_focused_pane(NavDirection::Right);
            }
            ShortcutAction::SwapUp if from_palette || self.surface.is_terminal() => {
                self.swap_focused_pane(NavDirection::Up);
            }
            ShortcutAction::SwapDown if from_palette || self.surface.is_terminal() => {
                self.swap_focused_pane(NavDirection::Down);
            }
            ShortcutAction::GoLeft => self.navigate_pane_focus(NavDirection::Left),
            ShortcutAction::GoRight => self.navigate_pane_focus(NavDirection::Right),
            ShortcutAction::GoUp => self.navigate_pane_focus(NavDirection::Up),
            ShortcutAction::GoDown => self.navigate_pane_focus(NavDirection::Down),
            ShortcutAction::ClosePane if !from_palette && self.state.history.open => {
                self.state.history.close();
            }
            ShortcutAction::ClosePane => self.close_focused_pane(window),
            ShortcutAction::CloseTab => {
                self.close_tab_by_index(self.state.layout.active_tab_index(), window);
            }
            ShortcutAction::KillPane => self.kill_focused_pane(window),
            ShortcutAction::NextTab => self.cycle_workspace_tab(1),
            ShortcutAction::PreviousTab => self.cycle_workspace_tab(-1),
            ShortcutAction::SelectTab(index) => self.select_workspace_tab(index.saturating_sub(1)),
            ShortcutAction::RenameTab => self.open_rename_active_tab_modal(),
            ShortcutAction::TogglePinTab => self.toggle_pin_active_tab(),
            ShortcutAction::MoveTabLeft => self.move_active_tab(-1),
            ShortcutAction::MoveTabRight => self.move_active_tab(1),
            ShortcutAction::ParkTab => self.park_active_tab(),
            ShortcutAction::RestoreParkedTab => self.restore_latest_parked_tab(),
            ShortcutAction::NextAgent => self.cycle_agent_focus(1),
            ShortcutAction::PreviousAgent => self.cycle_agent_focus(-1),
            ShortcutAction::NextAttentionAgent => self.jump_to_next_attention_agent(),
            ShortcutAction::FindInTerminal => self.open_terminal_search(),
            ShortcutAction::ClearTerminal if terminal_ready => self.clear_focused_terminal(),
            ShortcutAction::ZoomIn => {
                self.zoom_terminal_font_by(TERMINAL_FONT_ZOOM_STEP_PX, window)
            }
            ShortcutAction::ZoomOut => {
                self.zoom_terminal_font_by(-TERMINAL_FONT_ZOOM_STEP_PX, window);
            }
            ShortcutAction::ResetFontSize => self.reset_terminal_font_size(window),
            ShortcutAction::TerminalLineStart => self.send_terminal_edit(b"\x01"),
            ShortcutAction::TerminalLineEnd => self.send_terminal_edit(b"\x05"),
            ShortcutAction::TerminalClearLine => self.send_terminal_edit(b"\x15"),
            ShortcutAction::TerminalWordLeft => self.send_terminal_edit(b"\x1bb"),
            ShortcutAction::TerminalWordRight => self.send_terminal_edit(b"\x1bf"),
            ShortcutAction::TerminalDeleteWord => self.send_terminal_edit(b"\x17"),
            _ => return false,
        }
        true
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let key_char = ks.key_char.as_deref();
        let cmd = ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let ctrl = ks.modifiers.control;
        let alt = ks.modifiers.alt;

        // While IME preedit composition is active, suppress raw non-command keystrokes so
        // composition never leaks or duplicates into PTY/inputs.
        if self.ime.is_composing() && !cmd && !ctrl {
            if key == "escape" {
                self.ime.unmark();
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if self.settings_open {
            self.handle_settings_key(event, window, cx);
            return;
        }
        if self.handle_space_modal_key(event, cx) {
            return;
        }
        if self.handle_tab_rename_modal_key(event, cx) {
            return;
        }

        let input_chord = KeyChord::from_gpui_keystroke(cmd, ctrl, alt, shift, key, key_char);
        let global_action = input_chord
            .as_ref()
            .and_then(|chord| self.keymap.resolve_chord(chord, &[ActionContext::Global]));

        if global_action == Some(ShortcutAction::OpenSettings) {
            self.open_settings();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.handle_launcher_key(event, cx) {
            return;
        }
        if self.agents_panel.open {
            self.handle_agents_panel_key(event, cx);
            return;
        }
        if let Some(
            action @ (ShortcutAction::ToggleAgents
            | ShortcutAction::JumpToNeedsYou
            | ShortcutAction::NextAttentionAgent
            | ShortcutAction::OpenActionPalette
            | ShortcutAction::OpenPalette),
        ) = global_action
        {
            self.dispatch_shortcut_action(action, false, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.palette.open {
            self.handle_palette_key(event, window, cx);
            return;
        }
        if self.skill_open {
            if key == "escape" || (cmd && key == "w") {
                self.skill_open = false;
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.handle_media_paste_key(event, cx) {
            return;
        }
        if self.handle_terminal_search_key(event, window, cx) {
            return;
        }

        let resolved_action = input_chord.as_ref().and_then(|chord| {
            if self.surface.is_terminal() && !self.state.history.open {
                self.keymap.resolve_chord(
                    chord,
                    &[
                        ActionContext::Terminal,
                        ActionContext::Workspace,
                        ActionContext::Global,
                    ],
                )
            } else {
                self.keymap
                    .resolve_chord(chord, &[ActionContext::Workspace, ActionContext::Global])
            }
        });
        if let Some(action) = resolved_action
            .filter(|action| !action.is_terminal_edit() || self.terminal_edit_target_available())
        {
            if self.dispatch_shortcut_action(action, false, window, cx) {
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }

        // Native macOS clipboard / select-all shortcuts (not overridden by custom keymap).
        if cmd && !ctrl && !alt {
            cx.stop_propagation();
            match key.to_ascii_lowercase().as_str() {
                "c" if !shift && self.surface.is_terminal() && !self.state.history.open => {
                    let pane_id = self.state.layout.focused_pane_id();
                    if self.copy_pane_selection(pane_id, cx) {
                        cx.notify();
                    }
                    return;
                }
                "a" if !shift => {
                    if self.surface.is_terminal()
                        && !self.state.history.open
                        && !self.state.banner_reply_focused
                        && !self.state.quick_reply_focused
                    {
                        let pane_id = self.state.layout.focused_pane_id();
                        if self.select_all_in_pane(pane_id) {
                            cx.notify();
                        }
                    }
                    return;
                }
                "v" if !shift => {
                    if self.state.history.open
                        || self.state.banner_reply_focused
                        || self.state.quick_reply_focused
                    {
                        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                            let single_line = text.replace(['\r', '\n'], " ");
                            if self.state.history.open {
                                if self.state.history.search_focused {
                                    self.state.history.push_str(&single_line);
                                }
                            } else if self.state.banner_reply_focused {
                                self.state.banner_reply_draft.push_str(&single_line);
                            } else if self.state.quick_reply_focused {
                                self.state.quick_reply.push_str(&single_line);
                            }
                            cx.notify();
                        }
                    } else if self.surface.is_terminal()
                        && let Some(item) = cx.read_from_clipboard()
                    {
                        match extract_clipboard_payload(&item) {
                            ClipboardPayload::Files(paths) => {
                                let pane_id = self.state.layout.focused_pane_id();
                                self.stage_files_for_pane(
                                    pane_id,
                                    &paths,
                                    MediaPasteSource::ClipboardFiles,
                                );
                                cx.notify();
                            }
                            ClipboardPayload::Image { format, bytes } => {
                                let pane_id = self.state.layout.focused_pane_id();
                                self.stage_clipboard_image_for_pane(pane_id, &bytes, format);
                                cx.notify();
                            }
                            ClipboardPayload::Text(text) => {
                                if let Some(pane_id) =
                                    terminal_input_target(&self.state, &self.surface)
                                {
                                    if let Some(rt) = self.panes.get_mut(&pane_id) {
                                        rt.selection = None;
                                    }
                                    self.snap_pane_to_bottom(pane_id);
                                    let bracketed = self
                                        .panes
                                        .get(&pane_id)
                                        .is_some_and(|rt| rt.grid.bracketed_paste());
                                    self.send_raw_input(
                                        pane_id,
                                        encode_paste_for_mode(&text, bracketed),
                                    );
                                    cx.notify();
                                }
                            }
                            ClipboardPayload::Empty => {}
                        }
                    }
                    return;
                }
                _ => {
                    if !shift && self.surface.is_terminal() {
                        if key_char == Some("[") {
                            self.cycle_pane_focus(-1);
                            cx.notify();
                        } else if key_char == Some("]") {
                            self.cycle_pane_focus(1);
                            cx.notify();
                        }
                    }
                    return;
                }
            }
        }

        // History & Revive drawer input handling.
        if self.state.history.open {
            match key.to_ascii_lowercase().as_str() {
                "escape" => self.state.history.close(),
                "tab" => {
                    self.state.history.tab = match self.state.history.tab {
                        HistoryTab::Sessions => HistoryTab::Teams,
                        HistoryTab::Teams => HistoryTab::Sessions,
                    };
                }
                "backspace" => self.state.history.backspace(),
                "space" => self.state.history.push_str(" "),
                _ => {
                    if !ctrl
                        && !cmd
                        && let Some(ch) = key_char
                        && !ch.is_empty()
                        && !ch.chars().all(char::is_control)
                    {
                        self.state.history.push_str(ch);
                    }
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if !self.surface.is_terminal() {
            if key == "escape" {
                self.show_terminal();
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }

        // Needs You Banner inline quick-reply input handling.
        if self.state.banner_reply_focused {
            match key.to_ascii_lowercase().as_str() {
                "escape" => self.state.banner_reply_focused = false,
                "enter" | "return" => self.submit_banner_quick_reply(),
                "backspace" => {
                    self.state.banner_reply_draft.pop();
                }
                "space" => self.state.banner_reply_draft.push(' '),
                _ => {
                    if !ctrl
                        && !cmd
                        && let Some(ch) = key_char
                        && !ch.is_empty()
                        && !ch.chars().all(char::is_control)
                    {
                        self.state.banner_reply_draft.push_str(ch);
                    }
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Bottom quick-reply bar input handling.
        if self.state.quick_reply_focused {
            match key.to_ascii_lowercase().as_str() {
                "escape" => self.state.quick_reply_focused = false,
                "enter" | "return" => self.submit_quick_reply(),
                "backspace" => {
                    self.state.quick_reply.pop();
                }
                "space" => self.state.quick_reply.push(' '),
                _ => {
                    if !ctrl
                        && !cmd
                        && let Some(ch) = key_char
                        && !ch.is_empty()
                        && !ch.chars().all(char::is_control)
                    {
                        self.state.quick_reply.push_str(ch);
                    }
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Keyboard scrollback navigation (`Shift+PageUp` / `Shift+PageDown`) on focused pane.
        if ks.modifiers.shift && !cmd && !ctrl && !alt {
            match key.to_ascii_lowercase().as_str() {
                "pageup" => {
                    let pane_id = self.state.layout.focused_pane_id();
                    self.scroll_pane_by_page(pane_id, true);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "pagedown" => {
                    let pane_id = self.state.layout.focused_pane_id();
                    self.scroll_pane_by_page(pane_id, false);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Dismiss unpinned Peek drawer on bare Escape without disturbing main terminal focus;
        // when Peek is pinned, Escape passes straight through to the focused terminal PTY.
        if !cmd
            && !ctrl
            && !alt
            && !shift
            && key.eq_ignore_ascii_case("escape")
            && self.peek.dismiss_if_unpinned()
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Forward raw terminal keystrokes to the focused attached pane.
        if let Some(pane_id) = terminal_input_target(&self.state, &self.surface)
            && let Some(bytes) = encode_keystroke_with_shift(key, key_char, shift, ctrl, alt, cmd)
        {
            let cleared_sel = self
                .panes
                .get_mut(&pane_id)
                .and_then(|rt| rt.selection.take())
                .is_some();
            let snapped = self.snap_pane_to_bottom(pane_id);
            self.send_raw_input(pane_id, bytes);
            cx.stop_propagation();
            if snapped || cleared_sel {
                cx.notify();
            }
        }
    }

    fn render_workspace_tabs_bar(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = self.workspace_chrome();
        let palette = self.theme();
        let active_tab_idx = self.state.layout.active_tab_index();
        let tab_count = self.state.layout.tabs().len();
        let parked_count = self.state.layout.parked_tabs.len();
        let bg_jobs_count = collect_background_jobs(&self.state).len();
        let peek_open = self.peek.open;
        let workspace_tabs: Vec<gpui::Stateful<Div>> = self
            .state
            .layout
            .tabs()
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let selected = idx == active_tab_idx && self.surface.is_terminal();
                let pane_ids = tab.pane_ids();
                let pane_count = pane_ids.len();
                let is_pinned = tab.pinned;
                let is_zoomed = tab.zoomed_pane.is_some() && pane_count > 1;

                let tab_needs_you = pane_ids.iter().any(|&pid| {
                    tab.root
                        .session_for_pane(pid)
                        .and_then(|sid| self.state.session_by_id(sid))
                        .is_some_and(|s| {
                            !s.process.is_exited() && s.status.state == AgentState::Blocked
                        })
                });
                let tab_unread_done = pane_ids.iter().any(|&pid| {
                    tab.root.session_for_pane(pid).is_some_and(|sid| {
                        self.state.attention.unread_reason(sid)
                            == Some(UnreadReason::BackgroundDone)
                    })
                });

                let focused_session = tab
                    .active_session_id()
                    .and_then(|sid| self.state.session_by_id(sid));
                let agent_visual = focused_session.map(|s| self.state.agent_visual_for(s));

                let label = workspace_tab_label(
                    tab.title.as_deref(),
                    focused_session.and_then(|session| session.name.as_deref()),
                    idx + 1,
                );

                let tab_id = tab.id;
                let tab_bounds_map = self.tab_bounds.clone();
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ws-tab-{tab_id}"
                    ))))
                    .debug_selector(|| "ws-tab-pill".to_owned())
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .max_w(px(210.0))
                    .px_2()
                    .py(px(3.0))
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        rgb(palette.accent)
                    } else if tab_needs_you {
                        rgba(0xF59E0B66)
                    } else {
                        rgb(palette.border_subtle)
                    })
                    .bg(if selected {
                        rgb(palette.bg_active)
                    } else {
                        rgb(palette.bg_elevated)
                    })
                    .text_xs()
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected {
                        rgb(palette.text_primary)
                    } else {
                        rgb(palette.text_secondary)
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(palette.bg_hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            if event.click_count == 2 {
                                view.dragging_tab = None;
                                view.select_workspace_tab(idx);
                                view.open_rename_tab_modal(tab_id);
                                cx.notify();
                            } else {
                                view.dragging_tab = Some(idx);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.select_workspace_tab(idx);
                        cx.notify();
                    }))
                    .child(
                        gpui::canvas(
                            move |bounds, _window, _cx| {
                                tab_bounds_map.borrow_mut().insert(idx, bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when(is_pinned, |pill| {
                        pill.child(
                            div()
                                .debug_selector(move || format!("ws-tab-pin-{idx}"))
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(chrome.accent))
                                .child("★"),
                        )
                    })
                    .when(tab_needs_you, |pill| {
                        pill.child(
                            div()
                                .flex_none()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgb(chrome.accent_amber)),
                        )
                    })
                    .when(!tab_needs_you && tab_unread_done, |pill| {
                        pill.child(
                            div()
                                .flex_none()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgb(chrome.accent_emerald)),
                        )
                    })
                    .when_some(agent_visual, |pill, vis| {
                        pill.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(vis.accent_rgb))
                                .child(vis.icon_glyph),
                        )
                    })
                    .child(with_hit_target(
                        div()
                            .debug_selector(move || format!("ws-tab-idx-{idx}"))
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                        format!("ws-tab-idx-{idx}"),
                    ))
                    .when(pane_count > 1, |pill| {
                        pill.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(if is_zoomed {
                                    chrome.accent
                                } else {
                                    chrome.text_muted
                                }))
                                .child(if is_zoomed {
                                    format!("· {pane_count}Z")
                                } else {
                                    format!("· {pane_count}")
                                }),
                        )
                    })
                    .when(tab_count > 1 && !is_pinned, |pill| {
                        pill.child(with_hit_target(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "ws-tab-close-{tab_id}"
                                ))))
                                .debug_selector(move || format!("ws-tab-close-{idx}"))
                                .flex_none()
                                .ml(px(2.0))
                                .px(px(3.0))
                                .rounded_sm()
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(rgb(chrome.bg_input))
                                        .text_color(rgb(chrome.text_primary))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.focus_handle.focus(window, cx);
                                    view.close_tab_by_index(idx, window);
                                    cx.notify();
                                }))
                                .child("×"),
                            format!("ws-tab-close-{idx}"),
                        ))
                    })
            })
            .collect();

        titlebar_drag_container()
            .id("terminal-tabs-titlebar")
            .debug_selector(|| "terminal-tabs-titlebar".to_owned())
            .flex()
            .items_center()
            .gap_1()
            .h(px(43.0))
            .flex_none()
            .pl(px(if self.state.layout.sidebar_visible {
                8.0
            } else {
                72.0
            }))
            .pr_2()
            .bg(rgb(palette.bg_surface))
            .border_b_1()
            .border_color(rgb(palette.border))
            .when(!self.state.layout.sidebar_visible, |bar| {
                bar.child(
                    button(chrome, "workspace-show-sidebar", "Teams")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.state.layout.sidebar_visible = true;
                            view.save_layout();
                            cx.notify();
                        })),
                )
            })
            .child(with_hit_target(
                div()
                    .id("terminal-tabs")
                    .debug_selector(|| "terminal-tabs".to_owned())
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w(px(0.0))
                    .flex_1()
                    .overflow_x_scroll()
                    .children(workspace_tabs),
                "terminal-tabs",
            ))
            .child(
                button(chrome, "ws-tab-new-btn", "+")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .debug_selector(|| "ws-tab-new-btn".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.open_new_tab();
                        cx.notify();
                    })),
            )
            .when(bg_jobs_count > 0, |bar| {
                bar.child(
                    button(chrome, "ws-bg-jobs-btn", format!("Bg ({bg_jobs_count})"))
                        .border_1()
                        .border_color(rgb(if peek_open {
                            chrome.accent
                        } else {
                            chrome.border
                        }))
                        .text_color(rgb(chrome.accent))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.toggle_peek();
                            cx.notify();
                        })),
                )
            })
            .when(parked_count > 0, |bar| {
                bar.child(
                    button(
                        chrome,
                        "ws-parked-tabs-btn",
                        format!("Parked ({parked_count})"),
                    )
                    .text_color(rgb(chrome.accent))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.open_parked_tabs_palette();
                        cx.notify();
                    })),
                )
            })
            .when(self.surface.is_terminal(), |row| {
                row.child(
                    button(
                        chrome,
                        "split-right",
                        if compact { "Split →" } else { "Split Right" },
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.split_focused_pane(SplitAxis::Horizontal);
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        chrome,
                        "split-down",
                        if compact { "Split ↓" } else { "Split Down" },
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.split_focused_pane(SplitAxis::Vertical);
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        chrome,
                        "terminal-inspector",
                        if compact { "Info" } else { "Inspector" },
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.toggle_inspector();
                        cx.notify();
                    })),
                )
            })
    }

    fn render_needs_you_banner(
        &self,
        item: NeedsYouItem,
        total: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let now_ms = now_epoch_ms();
        let waited = format_wait_duration(item.since_ms, now_ms);
        let focus_id = item.session_id.clone();
        let draft = &self.state.banner_reply_draft;
        let focused = self.state.banner_reply_focused;
        let has_draft = !draft.is_empty();
        let draft_display = if has_draft {
            if focused {
                format!("{draft}▏")
            } else {
                draft.clone()
            }
        } else if focused {
            "▏ Type reply & Enter...".to_owned()
        } else {
            "Quick reply...".to_owned()
        };

        let choice_buttons: Vec<gpui::Stateful<Div>> = item
            .choices
            .iter()
            .take(4)
            .enumerate()
            .map(|(idx, choice)| {
                let target = item.session_id.clone();
                let reply_text = choice.clone();
                let label = choice.clone();
                with_hit_target(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "ny-choice-{idx}-{label}"
                        ))))
                        .debug_selector(move || format!("ny-choice-{idx}"))
                        .px_2()
                        .py(px(2.0))
                        .rounded_sm()
                        .bg(rgba(0xF59E0B2A))
                        .border_1()
                        .border_color(rgb(chrome.accent_amber))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(chrome.accent_amber))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba(0xF59E0B44)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.state.mark_session_read(&target);
                            view.backend.send(BackendCommand::QuickReply {
                                target: target.clone(),
                                text: reply_text.clone(),
                                no_enter: false,
                            });
                            cx.notify();
                        }))
                        .child(label),
                    format!("ny-choice-{idx}"),
                )
            })
            .collect();

        let queue_idx = self
            .state
            .banner_selected_index
            .min(total.saturating_sub(1))
            + 1;

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py(px(6.0))
            .bg(rgba(0xF59E0B18))
            .border_b_1()
            .border_color(rgba(0xF59E0B66))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.0))
                    .flex_1()
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .py(px(2.0))
                            .rounded_full()
                            .bg(rgb(chrome.accent_amber))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(chrome.bg_canvas))
                            .child("NEEDS YOU"),
                    )
                    .when(total > 1, |row| {
                        row.child(
                            div()
                                .id("ny-cycle-btn")
                                .debug_selector(|| "ny-cycle-btn".to_owned())
                                .flex_none()
                                .px_2()
                                .py(px(2.0))
                                .rounded_sm()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgba(0xF59E0B66))
                                .text_xs()
                                .text_color(rgb(chrome.accent_amber))
                                .cursor_pointer()
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.focus_handle.focus(window, cx);
                                    view.state.cycle_needs_you_selection();
                                    cx.notify();
                                }))
                                .child(format!("{queue_idx}/{total} ▸")),
                        )
                    })
                    .child(render_agent_badge(&item.agent))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.text_primary))
                            .child(item.display_name),
                    )
                    .when_some(item.team_name, |row, team| {
                        row.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgb(chrome.border))
                                .text_xs()
                                .text_color(rgb(chrome.text_secondary))
                                .child(team),
                        )
                    })
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(chrome.text_primary))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(item.reason),
                    )
                    .when(item.inferred, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded_sm()
                                .bg(rgba(0xF59E0B22))
                                .border_1()
                                .border_color(rgba(0xF59E0B55))
                                .text_xs()
                                .text_color(rgb(chrome.accent_amber))
                                .child("inferred"),
                        )
                    })
                    .child(
                        self.apply_mono_font(div())
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(chrome.accent_amber))
                            .child(waited),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_none()
                    .child(with_hit_target(
                        div()
                            .id("ny-focus-btn")
                            .debug_selector(|| "ny-focus-btn".to_owned())
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(rgb(chrome.bg_elevated))
                            .border_1()
                            .border_color(rgb(chrome.accent))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(chrome.accent))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.state.clear_text_focus();
                                view.focus_session_in_workspace(focus_id.clone());
                                cx.notify();
                            }))
                            .child("Focus"),
                        "ny-focus-btn",
                    ))
                    .children(choice_buttons)
                    .child(with_hit_target(
                        self.apply_mono_font(div())
                            .id("ny-reply-input")
                            .debug_selector(|| "ny-reply-input".to_owned())
                            .w(px(170.0))
                            .h(px(24.0))
                            .px_2()
                            .rounded_sm()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(if focused {
                                rgb(chrome.accent_amber)
                            } else {
                                rgb(chrome.border)
                            })
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(if has_draft {
                                rgb(chrome.text_primary)
                            } else {
                                rgb(chrome.text_muted)
                            })
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .cursor_text()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.state.clear_text_focus();
                                view.state.banner_reply_focused = true;
                                cx.notify();
                            }))
                            .child(draft_display),
                        "ny-reply-input",
                    ))
                    .child(with_hit_target(
                        div()
                            .id("ny-reply-send-btn")
                            .debug_selector(|| "ny-reply-send-btn".to_owned())
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(if has_draft {
                                rgb(chrome.accent_amber)
                            } else {
                                rgb(chrome.bg_input)
                            })
                            .border_1()
                            .border_color(if has_draft {
                                rgb(chrome.accent_amber)
                            } else {
                                rgb(chrome.border)
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if has_draft {
                                rgb(chrome.bg_canvas)
                            } else {
                                rgb(chrome.text_muted)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.submit_banner_quick_reply();
                                cx.notify();
                            }))
                            .child("Send"),
                        "ny-reply-send-btn",
                    )),
            )
    }

    fn render_terminal_search_bar(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let query_text = self.term_search.query.clone();
        let preedit = self.ime.marked_text.clone();
        let counter = self.term_search.counter_label();
        let case_active = self.term_search.case_sensitive;
        let has_matches = !self.term_search.matches.is_empty();

        with_hit_target(
            div()
                .id("term-search-bar")
                .debug_selector(|| "term-search-bar".to_owned())
                .absolute()
                .top(px(8.0))
                .right(px(14.0))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(4.0))
                .rounded_md()
                .bg(rgb(chrome.bg_elevated))
                .border_1()
                .border_color(rgb(chrome.accent))
                .shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .child(with_hit_target(
                    div()
                        .id("term-search-input")
                        .debug_selector(|| "term-search-input".to_owned())
                        .w(px(176.0))
                        .px_2()
                        .py(px(2.0))
                        .rounded_sm()
                        .bg(rgb(chrome.bg_input))
                        .border_1()
                        .border_color(rgb(chrome.border))
                        .text_xs()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(if query_text.is_empty() && preedit.is_empty() {
                            div()
                                .text_color(rgb(chrome.text_muted))
                                .child("Find in terminal...")
                        } else {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .text_color(rgb(chrome.text_primary))
                                .child(query_text)
                                .when(!preedit.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .border_b_1()
                                            .border_color(rgb(chrome.accent))
                                            .text_color(rgb(chrome.accent))
                                            .child(preedit),
                                    )
                                })
                        }),
                    "term-search-input",
                ))
                .child(
                    div()
                        .min_w(px(40.0))
                        .px_1()
                        .text_xs()
                        .text_color(rgb(if has_matches {
                            chrome.text_secondary
                        } else {
                            chrome.text_muted
                        }))
                        .child(counter),
                )
                .child(with_hit_target(
                    div()
                        .id("term-search-case")
                        .debug_selector(|| "term-search-case".to_owned())
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(if case_active {
                            chrome.accent
                        } else {
                            chrome.border_subtle
                        }))
                        .bg(if case_active {
                            rgba((chrome.accent << 8) | 0x26)
                        } else {
                            rgba(0x00000000)
                        })
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if case_active {
                            chrome.accent
                        } else {
                            chrome.text_secondary
                        }))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.toggle_terminal_search_case();
                            cx.notify();
                        }))
                        .child("Aa"),
                    "term-search-case",
                ))
                .child(with_hit_target(
                    div()
                        .id("term-search-prev")
                        .debug_selector(|| "term-search-prev".to_owned())
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(rgb(chrome.bg_hover))
                                .text_color(rgb(chrome.text_primary))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.prev_terminal_search_match();
                            cx.notify();
                        }))
                        .child("↑"),
                    "term-search-prev",
                ))
                .child(with_hit_target(
                    div()
                        .id("term-search-next")
                        .debug_selector(|| "term-search-next".to_owned())
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(rgb(chrome.bg_hover))
                                .text_color(rgb(chrome.text_primary))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.next_terminal_search_match();
                            cx.notify();
                        }))
                        .child("↓"),
                    "term-search-next",
                ))
                .child(with_hit_target(
                    div()
                        .id("term-search-close")
                        .debug_selector(|| "term-search-close".to_owned())
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(rgb(chrome.bg_hover))
                                .text_color(rgb(chrome.text_primary))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.close_terminal_search(window, cx);
                            cx.notify();
                        }))
                        .child("×"),
                    "term-search-close",
                )),
            "term-search-bar",
        )
    }

    fn render_media_paste_preview(
        &self,
        pending: &PendingMediaPaste,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let badge = pending.source_badge();
        let summary = pending.summary_title();
        let target_label = format!("→ {}", pending.target.display_label);
        let items_summary = pending.item_list_summary();
        let payload_preview = {
            let max_chars = 140;
            if pending.escaped_payload.chars().count() > max_chars {
                let truncated: String = pending.escaped_payload.chars().take(max_chars).collect();
                format!("{truncated}…")
            } else {
                pending.escaped_payload.clone()
            }
        };

        with_hit_target(
            div()
                .id("media-paste-preview")
                .debug_selector(|| "media-paste-preview".to_owned())
                .absolute()
                .bottom(px(8.0))
                .left(px(10.0))
                .right(px(10.0))
                .max_w(px(560.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(chrome.bg_elevated))
                .border_1()
                .border_color(rgb(chrome.accent))
                .shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded_sm()
                                        .bg(rgba((chrome.accent << 8) | 0x26))
                                        .border_1()
                                        .border_color(rgb(chrome.accent))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(chrome.accent))
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(chrome.text_primary))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(summary),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(180.0))
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(target_label),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(items_summary),
                )
                .child(
                    self.apply_mono_font(div())
                        .px_2()
                        .py(px(3.0))
                        .rounded_sm()
                        .bg(rgb(chrome.bg_input))
                        .border_1()
                        .border_color(rgb(chrome.border))
                        .text_xs()
                        .text_color(rgb(chrome.accent))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(payload_preview),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child("Enter to paste · Esc to cancel"),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(with_hit_target(
                                    div()
                                        .id("media-paste-cancel")
                                        .debug_selector(|| "media-paste-cancel".to_owned())
                                        .px_2()
                                        .py(px(3.0))
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(rgb(chrome.border))
                                        .text_xs()
                                        .text_color(rgb(chrome.text_secondary))
                                        .cursor_pointer()
                                        .hover(move |s| {
                                            s.bg(rgb(chrome.bg_hover))
                                                .text_color(rgb(chrome.text_primary))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.cancel_media_paste();
                                            cx.notify();
                                        }))
                                        .child("Cancel"),
                                    "media-paste-cancel",
                                ))
                                .child(with_hit_target(
                                    div()
                                        .id("media-paste-confirm")
                                        .debug_selector(|| "media-paste-confirm".to_owned())
                                        .px_3()
                                        .py(px(3.0))
                                        .rounded_sm()
                                        .bg(rgba((chrome.accent << 8) | 0x26))
                                        .border_1()
                                        .border_color(rgb(chrome.accent))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(chrome.accent))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgba((chrome.accent << 8) | 0x3D)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.confirm_media_paste();
                                            cx.notify();
                                        }))
                                        .child("Paste"),
                                    "media-paste-confirm",
                                )),
                        ),
                ),
            "media-paste-preview",
        )
    }

    fn render_media_paste_error(
        &self,
        notice: &MediaPasteNotice,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let title = notice.title.clone();
        let detail = notice.detail.clone();

        with_hit_target(
            div()
                .id("media-paste-error")
                .debug_selector(|| "media-paste-error".to_owned())
                .absolute()
                .bottom(px(8.0))
                .left(px(10.0))
                .right(px(10.0))
                .max_w(px(560.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(chrome.bg_elevated))
                .border_1()
                .border_color(rgb(chrome.accent_red))
                .shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(chrome.accent_red))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.text_secondary))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(detail),
                        ),
                )
                .child(with_hit_target(
                    div()
                        .id("media-paste-error-dismiss")
                        .debug_selector(|| "media-paste-error-dismiss".to_owned())
                        .flex_none()
                        .px_2()
                        .py(px(3.0))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(chrome.border))
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(rgb(chrome.bg_hover))
                                .text_color(rgb(chrome.text_primary))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.dismiss_media_paste_notice();
                            cx.notify();
                        }))
                        .child("Dismiss"),
                    "media-paste-error-dismiss",
                )),
            "media-paste-error",
        )
    }

    fn render_terminal_pane(
        &self,
        pane_id: PaneId,
        pane_number: usize,
        can_close_pane: bool,
        is_zoomed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let palette = self.theme();
        let is_focused = self.state.layout.focused_pane_id() == pane_id
            && !self.state.quick_reply_focused
            && !self.state.banner_reply_focused
            && !self.launcher.open
            && !self.palette.open
            && !self.settings_open
            && !self.space_modal.open
            && !self.tab_rename_modal.open
            && !self.agents_panel.open
            && !self.skill_open
            && !self.state.history.open;
        let show_search_bar = self.term_search.open
            && self.surface.is_terminal()
            && self.state.layout.focused_pane_id() == pane_id;
        let media_preview = self
            .pending_media_paste
            .as_ref()
            .filter(|pending| self.surface.is_terminal() && pending.target.pane_id == pane_id);
        let media_error = if media_preview.is_none() && self.surface.is_terminal() {
            self.media_paste_notice.as_ref().filter(|notice| {
                notice.pane_id == Some(pane_id)
                    || (notice.pane_id.is_none() && self.state.layout.focused_pane_id() == pane_id)
            })
        } else {
            None
        };
        let bound_id = self.state.layout.session_for_pane(pane_id);
        let session = bound_id.and_then(|id| self.state.session_by_id(id));
        let is_attached = bound_id.is_some()
            && self.state.live_panes.get(&pane_id).map(String::as_str) == bound_id;
        let is_spawning = self.spawning_panes.contains(&pane_id);
        let follow_tail = self.panes.get(&pane_id).is_none_or(|rt| rt.follow_tail);
        let single_pane = self.state.layout.active_tab().pane_count() == 1;
        let exceptional = session.is_some_and(|session| {
            matches!(
                session.status.state,
                AgentState::Blocked | AgentState::Error
            ) || session.process.is_exited()
        });
        let show_header = !single_pane
            || is_zoomed
            || exceptional
            || can_close_pane
            || self.has_non_empty_selection(pane_id)
            || !follow_tail
            || is_spawning;

        let zoom_badge = is_zoomed.then(|| {
            with_hit_target(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "pane-zoom-badge-{}",
                        pane_id.0
                    ))))
                    .debug_selector(|| "pane-zoom-badge".to_owned())
                    .flex_none()
                    .px_2()
                    .py(px(1.0))
                    .rounded_full()
                    .bg(rgba((chrome.accent << 8) | 0x26))
                    .border_1()
                    .border_color(rgb(chrome.accent))
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(chrome.accent))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgba((chrome.accent << 8) | 0x3D)))
                    .tooltip(|_, cx| {
                        cx.new(|_| TextTooltip("Click or press ⌘⇧↩ to restore split panes".into()))
                            .into()
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_handle.focus(window, cx);
                        view.toggle_zoom_focused_pane();
                        cx.notify();
                    }))
                    .child("ZOOMED"),
                "pane-zoom-badge",
            )
        });

        let zoom_btn = (!single_pane && !is_zoomed).then(|| {
            with_hit_target(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "pane-zoom-btn-{}",
                        pane_id.0
                    ))))
                    .debug_selector(move || format!("pane-zoom-btn-{}", pane_id.0))
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded_sm()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(chrome.bg_hover)).text_color(rgb(chrome.accent)))
                    .tooltip(|_, cx| cx.new(|_| TextTooltip("Zoom pane (⌘⇧↩)".into())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_handle.focus(window, cx);
                        view.state.layout.focus_pane(pane_id);
                        view.toggle_zoom_focused_pane();
                        cx.notify();
                    }))
                    .child("⤢"),
                format!("pane-zoom-btn-{}", pane_id.0),
            )
        });

        let kill_btn = (session.is_some_and(|s| !s.process.is_exited())
            && (!single_pane || is_zoomed))
            .then(|| {
                with_hit_target(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "pane-kill-btn-{}",
                            pane_id.0
                        ))))
                        .debug_selector(move || format!("pane-kill-btn-{}", pane_id.0))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_sm()
                        .text_xs()
                        .text_color(rgb(chrome.accent_red))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba(0xF8717126)))
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                TextTooltip("Kill session — terminate PTY process (⌘⌥W)".into())
                            })
                            .into()
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_handle.focus(window, cx);
                            view.kill_pane_by_id(pane_id, window);
                            cx.notify();
                        }))
                        .child("Kill"),
                    format!("pane-kill-btn-{}", pane_id.0),
                )
            });

        let close_btn = can_close_pane.then(|| {
            with_hit_target(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "pane-close-btn-{}",
                        pane_id.0
                    ))))
                    .debug_selector(move || format!("pane-close-btn-{}", pane_id.0))
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded_sm()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(rgb(chrome.bg_hover))
                            .text_color(rgb(chrome.text_primary))
                    })
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            TextTooltip(
                                "Close pane — detach only, keep session running (⌘W)".into(),
                            )
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_handle.focus(window, cx);
                        view.close_pane_by_id(pane_id, window);
                        cx.notify();
                    }))
                    .child("×"),
                format!("pane-close-btn-{}", pane_id.0),
            )
        });

        let header = match session {
            Some(s) => {
                let (state_label, state_color) = session_state_badge(s);
                let display_name = team_model::human_session_title(
                    s.name.as_deref(),
                    &self.state.agent_visual_for(s).display_name,
                    &s.cwd,
                    pane_number,
                );
                let is_lead = s.meta.role == TeamRole::Lead;

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(32.0))
                    .px_3()
                    .bg(rgb(palette.bg_elevated))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.text_primary))
                                    .child(display_name),
                            )
                            .when(!single_pane && is_lead, |row| {
                                row.child(render_lead_badge())
                            })
                            .when(!single_pane || exceptional, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .px_2()
                                        .rounded_full()
                                        .bg(rgb(chrome.bg_input))
                                        .border_1()
                                        .border_color(rgb(state_color))
                                        .text_xs()
                                        .text_color(rgb(state_color))
                                        .child(state_label),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_none()
                            .when(self.has_non_empty_selection(pane_id), |row| {
                                row.child(with_hit_target(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "pane-copy-btn-{}",
                                            pane_id.0
                                        ))))
                                        .debug_selector(move || {
                                            format!("pane-copy-btn-{}", pane_id.0)
                                        })
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_full()
                                        .bg(rgba(chrome.sky_tint(0x24)))
                                        .border_1()
                                        .border_color(rgba(chrome.sky_tint(0x77)))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(chrome.accent))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgba(chrome.sky_tint(0x38))))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.state.layout.focus_pane(pane_id);
                                            if view.copy_pane_selection(pane_id, cx) {
                                                cx.notify();
                                            }
                                        }))
                                        .child("Copy ⌘C"),
                                    format!("pane-copy-btn-{}", pane_id.0),
                                ))
                            })
                            .when(!follow_tail, |row| {
                                row.child(with_hit_target(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "pane-bottom-btn-{}",
                                            pane_id.0
                                        ))))
                                        .debug_selector(move || {
                                            format!("pane-bottom-btn-{}", pane_id.0)
                                        })
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_full()
                                        .bg(rgba(chrome.sky_tint(0x1F)))
                                        .border_1()
                                        .border_color(rgba(chrome.sky_tint(0x66)))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(chrome.accent))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgba(chrome.sky_tint(0x33))))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.state.layout.focus_pane(pane_id);
                                            view.snap_pane_to_bottom(pane_id);
                                            cx.notify();
                                        }))
                                        .child("↓ Bottom"),
                                    format!("pane-bottom-btn-{}", pane_id.0),
                                ))
                            })
                            .when(!single_pane, |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(if is_attached {
                                            rgb(chrome.accent_emerald)
                                        } else {
                                            rgb(chrome.text_muted)
                                        })
                                        .child(if is_attached { "● LIVE" } else { "○ IDLE" }),
                                )
                            })
                            .when_some(zoom_badge, |row, badge| row.child(badge))
                            .when_some(zoom_btn, |row, btn| row.child(btn))
                            .when_some(kill_btn, |row, btn| row.child(btn))
                            .when_some(close_btn, |row, btn| row.child(btn)),
                    )
            }
            None => div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(32.0))
                .px_3()
                .bg(rgb(chrome.bg_elevated))
                .border_b_1()
                .border_color(rgb(chrome.border))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(chrome.text_muted))
                        .child(if is_spawning {
                            format!("Pane {pane_number} — Starting shell...")
                        } else {
                            format!("Pane {pane_number} — Unassigned")
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .when_some(zoom_badge, |row, badge| row.child(badge))
                        .when_some(zoom_btn, |row, btn| row.child(btn))
                        .when_some(close_btn, |row, btn| row.child(btn)),
                ),
        };

        let body = if session.is_some()
            && let Some(rt) = self.panes.get(&pane_id)
        {
            let rendered = rt.grid.rendered_lines();
            let wants_pty_wheel = rt.grid.wants_pty_wheel();
            let selection_range = rt
                .selection
                .filter(|sel| !sel.is_empty())
                .map(|sel| sel.normalized(&rendered));
            let search_matches = if show_search_bar {
                self.term_search.matches.clone()
            } else {
                Vec::new()
            };
            let search_current = if show_search_bar && !search_matches.is_empty() {
                Some(self.term_search.current)
            } else {
                None
            };
            let font_px = self.terminal_font_size;
            let line_h_f32 = self.terminal_line_height;
            let line_h = px(line_h_f32);
            let char_w = self.terminal_char_width;

            // Visible 4px right-edge scrollbar geometry for scrollable normal-screen panes.
            let scroll_bounds = rt.scroll_handle.bounds();
            let viewport_h = scroll_bounds.size.height.as_f32();
            let max_offset_y = rt.scroll_handle.max_offset().y.as_f32();
            let offset_y = rt.scroll_handle.offset().y.as_f32();
            let track_h = (viewport_h - 8.0).max(0.0);
            let scrollbar_thumb = if !wants_pty_wheel && max_offset_y > 0.5 && track_h > 4.0 {
                compute_scrollbar_thumb(track_h, track_h + max_offset_y, offset_y)
            } else {
                None
            };

            // Subtle inline IME preedit pill positioned at the active terminal cursor.
            let ime_overlay = if is_focused && !show_search_bar && self.ime.is_composing() {
                let (cursor_row, cursor_col) = rt.grid.cursor_pos();
                let hist_len = if rt.grid.alternate_screen() {
                    0
                } else {
                    rendered.len().saturating_sub(usize::from(rt.grid.size().1))
                };
                let total_row = hist_len + usize::from(cursor_row);
                let top_px =
                    (TERMINAL_PADDING_PX + total_row as f32 * line_h_f32 + offset_y).max(4.0);
                let left_px = (TERMINAL_PADDING_PX + f32::from(cursor_col) * char_w).max(4.0);
                Some((left_px, top_px, self.ime.marked_text.clone()))
            } else {
                None
            };

            div()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(with_hit_target(
                    self.apply_mono_font(div())
                        .id(ElementId::Name(SharedString::from(format!(
                            "term-scroll-{}",
                            pane_id.0
                        ))))
                        .debug_selector(move || format!("term-scroll-{}", pane_id.0))
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .cursor_text()
                        .when(wants_pty_wheel, |el| el.overflow_hidden())
                        .when(!wants_pty_wheel, |el| el.overflow_y_scroll())
                        .track_scroll(&rt.scroll_handle)
                        .on_scroll(cx.listener(move |view, event: &ScrollEvent, _window, cx| {
                            view.handle_terminal_scroll(pane_id, event, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                view.handle_terminal_mouse_down(pane_id, event, window, cx);
                            }),
                        )
                        .p(px(TERMINAL_PADDING_PX))
                        .bg(rgb(palette.terminal_bg))
                        .text_size(px(font_px))
                        .line_height(line_h)
                        .flex()
                        .flex_col()
                        .child(
                            div().flex().flex_col().w_full().flex_shrink_0().children(
                                rendered
                                    .into_iter()
                                    .enumerate()
                                    .map(move |(line_idx, line)| {
                                        let line = remap_rendered_line(line, &palette);
                                        let line = apply_search_highlights(
                                            &line,
                                            line_idx,
                                            &search_matches,
                                            search_current,
                                        );
                                        let line = apply_selection_to_line(
                                            &line,
                                            line_idx,
                                            selection_range,
                                            palette.selection_bg,
                                        );
                                        if line.runs.is_empty() {
                                            div().h(line_h).flex_shrink_0().child(" ")
                                        } else {
                                            let segments = segment_line_for_cell_grid(&line);
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_shrink_0()
                                                .h(line_h)
                                                .whitespace_nowrap()
                                                .children(segments.into_iter().map(|seg| {
                                                    let mut span = div()
                                                        .text_color(rgb(seg.fg))
                                                        .whitespace_nowrap()
                                                        .child(seg.text);
                                                    if seg.fixed_width {
                                                        span = span
                                                            .w(px(seg.col_span as f32 * char_w))
                                                            .flex_none()
                                                            .overflow_hidden();
                                                    }
                                                    if let Some(bg) = seg.bg {
                                                        span = span.bg(rgb(bg));
                                                    }
                                                    if seg.bold {
                                                        span = span.font_weight(FontWeight::BOLD);
                                                    }
                                                    if seg.dim {
                                                        span = span.opacity(0.65);
                                                    }
                                                    span
                                                }))
                                        }
                                    }),
                            ),
                        ),
                    format!("term-scroll-{}", pane_id.0),
                ))
                .when_some(scrollbar_thumb, |wrap, (thumb_top, thumb_h)| {
                    wrap.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "term-scrollbar-{}",
                                pane_id.0
                            ))))
                            .absolute()
                            .top(px(4.0))
                            .bottom(px(4.0))
                            .right(px(3.0))
                            .w(px(4.0))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(thumb_top))
                                    .left_0()
                                    .w(px(4.0))
                                    .h(px(thumb_h))
                                    .rounded_full()
                                    .bg(rgba((chrome.text_secondary << 8) | 0x66)),
                            ),
                    )
                })
                .when_some(ime_overlay, |wrap, (left_px, top_px, preedit)| {
                    wrap.child(
                        self.apply_mono_font(div())
                            .id("term-ime-preedit")
                            .debug_selector(|| "term-ime-preedit".to_owned())
                            .absolute()
                            .left(px(left_px))
                            .top(px(top_px))
                            .px(px(3.0))
                            .h(line_h)
                            .rounded_sm()
                            .bg(rgb(0x1E293B))
                            .border_b_2()
                            .border_color(rgb(chrome.accent))
                            .text_size(px(font_px))
                            .line_height(line_h)
                            .text_color(rgb(chrome.text_primary))
                            .whitespace_nowrap()
                            .child(preedit),
                    )
                })
                .when(show_search_bar, |wrap| {
                    wrap.child(self.render_terminal_search_bar(cx))
                })
                .when_some(media_preview, |wrap, pending| {
                    wrap.child(self.render_media_paste_preview(pending, cx))
                })
                .when_some(media_error, |wrap, notice| {
                    wrap.child(self.render_media_paste_error(notice, cx))
                })
        } else {
            div()
                .relative()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "term-empty-{}",
                            pane_id.0
                        ))))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .bg(rgb(palette.terminal_bg))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.text_secondary))
                                .child(if is_spawning {
                                    "Starting Shell..."
                                } else {
                                    "No Session Attached"
                                }),
                        )
                        .child(div().text_xs().text_color(rgb(palette.text_muted)).child(
                            if is_spawning {
                                "Spawning terminal session in wells daemon..."
                            } else {
                                "Click a session in the sidebar, press ⌘D to split, or ⌘N to spawn."
                            },
                        )),
                )
                .when(show_search_bar, |wrap| {
                    wrap.child(self.render_terminal_search_bar(cx))
                })
                .when_some(media_preview, |wrap, pending| {
                    wrap.child(self.render_media_paste_preview(pending, cx))
                })
                .when_some(media_error, |wrap, notice| {
                    wrap.child(self.render_media_paste_error(notice, cx))
                })
        };

        let view = cx.entity();
        div()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(body) = bounds.get(usize::from(show_header)).copied() else {
                    return;
                };
                let width = body.size.width.as_f32();
                let height = body.size.height.as_f32();
                let view = view.clone();
                window.defer(cx, move |_window, cx| {
                    view.update(cx, |this, cx| {
                        if this.apply_measured_size(pane_id, width, height) {
                            cx.notify();
                        }
                    });
                });
            })
            .id(ElementId::Name(SharedString::from(format!(
                "pane-{}",
                pane_id.0
            ))))
            .debug_selector(move || format!("pane-{}", pane_id.0))
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .border_1()
            .border_color(if is_focused {
                rgb(palette.accent)
            } else {
                rgb(palette.border)
            })
            .rounded_md()
            .overflow_hidden()
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_color(rgb(chrome.accent))
                    .bg(rgba((chrome.accent << 8) | 0x14))
            })
            .on_drop::<ExternalPaths>(cx.listener(
                move |view, paths: &ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle.focus(window, cx);
                    view.stage_files_for_pane(
                        pane_id,
                        paths.paths(),
                        MediaPasteSource::DroppedFiles,
                    );
                    cx.notify();
                },
            ))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.state.clear_text_focus();
                let session_id = view
                    .state
                    .layout
                    .session_for_pane(pane_id)
                    .map(str::to_owned);
                view.last_jumped_peek_session = None;
                view.state.layout.focus_pane(pane_id);
                if let Some(session_id) = session_id {
                    view.state.mark_session_read(&session_id);
                    view.record_recent_destination(Destination::Terminal(session_id));
                }
                view.save_layout();
                view.request_inspector_refresh(false);
                cx.notify();
            }))
            .when(show_header, |pane| pane.child(header))
            .child(body)
    }

    fn render_split_node(
        &self,
        node: &SplitNode,
        path: Vec<bool>,
        pane_numbers: &HashMap<PaneId, usize>,
        can_close_pane: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        match node {
            SplitNode::Leaf { pane_id, .. } => {
                let num = pane_numbers.get(pane_id).copied().unwrap_or(1);
                div()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .child(self.render_terminal_pane(*pane_id, num, can_close_pane, false, cx))
            }
            SplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let mut first_path = path.clone();
                first_path.push(false);
                let mut second_path = path.clone();
                second_path.push(true);

                let first_el =
                    self.render_split_node(first, first_path, pane_numbers, can_close_pane, cx);
                let second_el =
                    self.render_split_node(second, second_path, pane_numbers, can_close_pane, cx);

                let is_dragging = self
                    .dragging_split
                    .as_ref()
                    .is_some_and(|drag| drag.path == path);

                let path_tag: String = if path.is_empty() {
                    "root".to_owned()
                } else {
                    path.iter().map(|&b| if b { '1' } else { '0' }).collect()
                };
                let divider_path = path.clone();
                let split_axis = *axis;

                let divider = match axis {
                    SplitAxis::Horizontal => div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "split-div-h-{path_tag}"
                        ))))
                        .flex_none()
                        .w(px(SPLIT_DIVIDER_PX))
                        .h_full()
                        .mx(px(2.0))
                        .rounded_full()
                        .cursor(CursorStyle::ResizeColumn)
                        .bg(if is_dragging {
                            rgb(chrome.accent)
                        } else {
                            rgba((chrome.border << 8) | 0xAA)
                        })
                        .hover(move |s| s.bg(rgb(chrome.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                if event.click_count >= 2 {
                                    view.dragging_split = None;
                                    view.state
                                        .layout
                                        .set_split_ratio(&divider_path, DEFAULT_SPLIT_RATIO);
                                    view.save_layout();
                                } else {
                                    view.dragging_split = Some(ActiveSplitDrag {
                                        path: divider_path.clone(),
                                        axis: split_axis,
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                    SplitAxis::Vertical => div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "split-div-v-{path_tag}"
                        ))))
                        .flex_none()
                        .h(px(SPLIT_DIVIDER_PX))
                        .w_full()
                        .my(px(2.0))
                        .rounded_full()
                        .cursor(CursorStyle::ResizeRow)
                        .bg(if is_dragging {
                            rgb(chrome.accent)
                        } else {
                            rgba((chrome.border << 8) | 0xAA)
                        })
                        .hover(move |s| s.bg(rgb(chrome.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                if event.click_count >= 2 {
                                    view.dragging_split = None;
                                    view.state
                                        .layout
                                        .set_split_ratio(&divider_path, DEFAULT_SPLIT_RATIO);
                                    view.save_layout();
                                } else {
                                    view.dragging_split = Some(ActiveSplitDrag {
                                        path: divider_path.clone(),
                                        axis: split_axis,
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                };

                let bounds_map = self.split_bounds.clone();
                let bounds_path = path;
                let container = div()
                    .on_children_prepainted(move |bounds, _window, _cx| {
                        if let (Some(first_b), Some(second_b)) = (bounds.first(), bounds.get(2)) {
                            let combined = first_b.union(second_b);
                            bounds_map
                                .borrow_mut()
                                .insert(bounds_path.clone(), combined);
                        }
                    })
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex();
                let container = match axis {
                    SplitAxis::Horizontal => container.flex_row(),
                    SplitAxis::Vertical => container.flex_col(),
                };

                container
                    .child(
                        div()
                            .flex_basis(px(0.0))
                            .flex_grow(*ratio)
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .flex()
                            .child(first_el),
                    )
                    .child(divider)
                    .child(
                        div()
                            .flex_basis(px(0.0))
                            .flex_grow(1.0 - *ratio)
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .flex()
                            .child(second_el),
                    )
            }
        }
    }

    fn render_workspace_panes(
        &self,
        window_width: f32,
        window_height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_tab = self.state.layout.active_tab();
        let pane_ids = active_tab.pane_ids();
        let can_close_pane = pane_ids.len() > 1;
        let pane_numbers: HashMap<PaneId, usize> = pane_ids
            .into_iter()
            .enumerate()
            .map(|(idx, pid)| (pid, idx + 1))
            .collect();
        let zoomed_pane = self.state.layout.zoomed_pane_id();
        let root = active_tab.root.clone();

        let content = if let Some(zoomed_id) = zoomed_pane {
            let num = pane_numbers.get(&zoomed_id).copied().unwrap_or(1);
            div()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex()
                .child(self.render_terminal_pane(zoomed_id, num, can_close_pane, true, cx))
        } else {
            self.render_split_node(&root, Vec::new(), &pane_numbers, can_close_pane, cx)
        };

        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .p_2()
            .flex()
            .flex_row()
            .child(content)
            .when(self.peek.open, |pane_area| {
                pane_area.child(self.render_peek_panel(window_width, window_height, cx))
            })
    }

    fn render_inspector_panel(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let vm = self.state.inspector_view_model();

        with_hit_target(
            div()
                .debug_selector(|| "inspector-panel".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .w(px(INSPECTOR_WIDTH))
                .h_full()
                .bg(rgb(chrome.bg_surface))
                .border_l_1()
                .border_color(rgb(chrome.border))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .h(px(34.0))
                        .px_3()
                        .bg(rgb(chrome.bg_elevated))
                        .border_b_1()
                        .border_color(rgb(chrome.border))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(chrome.text_primary))
                                .child("AGENT INSPECTOR"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(with_hit_target(
                                    div()
                                        .id("inspector-refresh-btn")
                                        .debug_selector(|| "inspector-refresh-btn".to_owned())
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_sm()
                                        .bg(rgb(chrome.bg_input))
                                        .border_1()
                                        .border_color(rgb(chrome.border))
                                        .text_xs()
                                        .text_color(rgb(chrome.text_secondary))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                                        .on_click(cx.listener(|view, _, _window, cx| {
                                            view.request_inspector_refresh(true);
                                            cx.notify();
                                        }))
                                        .child("↻"),
                                    "inspector-refresh-btn",
                                ))
                                .child(with_hit_target(
                                    div()
                                        .id("inspector-close-btn")
                                        .debug_selector(|| "inspector-close-btn".to_owned())
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_sm()
                                        .bg(rgb(chrome.bg_input))
                                        .border_1()
                                        .border_color(rgb(chrome.border))
                                        .text_xs()
                                        .text_color(rgb(chrome.text_secondary))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                                        .on_click(cx.listener(|view, _, _window, cx| {
                                            view.toggle_inspector();
                                            cx.notify();
                                        }))
                                        .child("✕"),
                                    "inspector-close-btn",
                                )),
                        ),
                )
                .child(
                    div()
                        .id("inspector-scroll")
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(match vm {
                            Some(vm) => self.render_inspector_body(vm, cx),
                            None => div()
                                .p_3()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(chrome.border_subtle))
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .child("Select a session to inspect identity, session hash, resume command, git status, and timeline."),
                        }),
                ),
            "inspector-panel",
        )
    }

    fn render_inspector_body(&self, vm: InspectorViewModel, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let copy_cmd = vm.resume_command.clone();
        let copy_session_id = vm.session_id.clone();
        let launch_command = self
            .state
            .session_by_id(&vm.session_id)
            .and_then(|session| session.command.first().cloned())
            .unwrap_or_default();
        let copy_launch_command = launch_command.clone();
        let revive_id = vm.session_id.clone();
        let kill_id = vm.session_id.clone();
        let promote_team_id = vm.team_id.clone();
        let promote_target = vm.session_id.clone();
        let running = vm.process_running;
        let adopt_session_id = vm.session_id.clone();
        let adopt_cwd = vm.cwd.clone();

        let role_label = match vm.role {
            TeamRole::Lead => "LEAD",
            TeamRole::Worker => "WORKER",
            TeamRole::Solo => "SOLO",
        };

        let git_section = match &vm.git {
            Some(git) => {
                let branch_label = git.branch.clone().unwrap_or_else(|| "detached".to_owned());
                let dirty_label = if git.dirty_count == 0 {
                    "clean".to_owned()
                } else {
                    format!("{} dirty", git.dirty_count)
                };
                let dirty_color = if git.dirty_count == 0 {
                    chrome.accent_emerald
                } else {
                    chrome.accent_amber
                };
                let preview_lines: Vec<String> = git
                    .short_status
                    .lines()
                    .take(6)
                    .map(str::to_owned)
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                self.apply_mono_font(div())
                                    .text_xs()
                                    .text_color(rgb(chrome.accent))
                                    .child(format!("⎇ {branch_label}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(dirty_color))
                                    .child(dirty_label),
                            ),
                    )
                    .when(!preview_lines.is_empty(), |box_div| {
                        box_div.child(
                            self.apply_mono_font(div())
                                .p_2()
                                .rounded_sm()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgb(chrome.border_subtle))
                                .text_xs()
                                .text_color(rgb(chrome.text_secondary))
                                .child(preview_lines.join("\n")),
                        )
                    })
            }
            None => div()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child("No git repository summary"),
        };

        let timeline_rows: Vec<Div> = vm
            .timeline
            .iter()
            .rev()
            .take(10)
            .map(|entry| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(chrome.bg_input))
                    .border_1()
                    .border_color(rgb(chrome.border_subtle))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(chrome.text_primary))
                            .child(entry.label.clone()),
                    )
                    .when_some(entry.detail.clone(), |row, detail| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(detail),
                        )
                    })
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            // Identity card.
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(render_agent_badge(&vm.agent))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .id("inspector-display-name")
                                            .tooltip({
                                                let title = vm.display_name.clone();
                                                move |_, cx| {
                                                    cx.new(|_| TextTooltip(title.clone().into()))
                                                        .into()
                                                }
                                            })
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(chrome.text_primary))
                                            .child(vm.display_name.clone()),
                                    ),
                            )
                            .when(vm.role == TeamRole::Lead, |row| {
                                row.child(render_lead_badge())
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(chrome.text_secondary))
                            .child(format!("{} · {}", vm.agent.display_name, role_label))
                            .child(
                                self.apply_mono_font(div())
                                    .text_color(rgb(chrome.text_muted))
                                    .child(short_session_id(&vm.session_id)),
                            ),
                    )
                    .when_some(vm.team_name.clone().or(vm.team_id.clone()), |card, team| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.accent))
                                .child(format!("Team: {team}")),
                        )
                    })
                    .when_some(vm.task_summary.clone(), |card, summary| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.text_secondary))
                                .child(summary),
                        )
                    }),
            )
            // Session Hash & Native Resume Command.
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.text_secondary))
                                    .child("SESSION HASH & RESUME"),
                            )
                            .child(
                                div()
                                    .id("inspector-copy-resume-btn")
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(rgba(chrome.sky_tint(0x24)))
                                    .border_1()
                                    .border_color(rgb(chrome.accent))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.accent))
                                    .cursor_pointer()
                                    .hover(move |s| s.opacity(0.9))
                                    .on_click(cx.listener(move |view, _, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_cmd.clone(),
                                        ));
                                        view.state.status_banner =
                                            Some("Copied resume command to clipboard".to_owned());
                                        cx.notify();
                                    }))
                                    .child("Copy Cmd"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(chrome.text_secondary))
                                    .child("SESSION ID"),
                            )
                            .child(
                                button(chrome, "inspector-copy-session-id", "Copy ID").on_click(
                                    cx.listener(move |view, _, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_session_id.clone(),
                                        ));
                                        view.state.status_banner =
                                            Some("Copied session ID".to_owned());
                                        cx.notify();
                                    }),
                                ),
                            ),
                    )
                    .child(
                        self.apply_mono_font(
                            div()
                                .id("inspector-session-id-value")
                                .w_full()
                                .h(px(26.0))
                                .overflow_scroll()
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgb(chrome.border_subtle))
                                .text_xs()
                                .text_color(rgb(chrome.text_primary))
                                .child(div().whitespace_nowrap().child(vm.session_id.clone())),
                        ),
                    )
                    .child(
                        self.apply_mono_font(div())
                            .text_xs()
                            .text_color(if vm.agent_session_hash.is_some() {
                                rgb(chrome.accent_emerald)
                            } else {
                                rgb(chrome.text_muted)
                            })
                            .child(
                                vm.agent_session_hash.clone().unwrap_or_else(|| {
                                    "No vendor session hash bound yet".to_owned()
                                }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(chrome.text_secondary))
                                    .child("LAUNCH EXECUTABLE"),
                            )
                            .child(
                                button(chrome, "inspector-copy-launch-executable", "Copy Path")
                                    .on_click(cx.listener(move |view, _, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_launch_command.clone(),
                                        ));
                                        view.state.status_banner =
                                            Some("Copied launch executable".to_owned());
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        self.apply_mono_font(
                            div()
                                .id("inspector-launch-executable-value")
                                .w_full()
                                .h(px(26.0))
                                .overflow_scroll()
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(rgb(chrome.bg_input))
                                .border_1()
                                .border_color(rgb(chrome.border_subtle))
                                .text_xs()
                                .text_color(rgb(chrome.text_primary))
                                .child(div().whitespace_nowrap().child(launch_command)),
                        ),
                    )
                    .child(
                        self.apply_mono_font(div())
                            .p_2()
                            .rounded_sm()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.border_subtle))
                            .text_xs()
                            .text_color(rgb(chrome.text_primary))
                            .child(vm.resume_command.clone()),
                    ),
            )
            // Workspace & Git summary.
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.text_secondary))
                            .child("WORKSPACE & GIT"),
                    )
                    .child(
                        self.apply_mono_font(div())
                            .text_xs()
                            .text_color(rgb(chrome.text_primary))
                            .child(vm.cwd.clone()),
                    )
                    .when_some(vm.worktree_path.clone(), |sec, wt| {
                        sec.child(
                            self.apply_mono_font(div())
                                .text_xs()
                                .text_color(rgb(chrome.accent_amber))
                                .child(format!("worktree: {wt}")),
                        )
                    })
                    .child(git_section),
            )
            // Quick actions.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .id("inspector-revive-btn")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(0x34D39922))
                            .border_1()
                            .border_color(rgb(chrome.accent_emerald))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.accent_emerald))
                            .cursor_pointer()
                            .hover(move |s| s.opacity(0.9))
                            .on_click(cx.listener(move |view, _, _window, cx| {
                                view.backend.send(BackendCommand::ReviveSession {
                                    session_id: revive_id.clone(),
                                });
                                cx.notify();
                            }))
                            .child("Revive"),
                    )
                    .when(vm.team_id.is_none() && running, |row| {
                        let session_id = adopt_session_id.clone();
                        let cwd = adopt_cwd.clone();
                        row.child(
                            div()
                                .id("inspector-adopt-team-btn")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgba((chrome.accent << 8) | 0x22))
                                .border_1()
                                .border_color(rgb(chrome.accent))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(chrome.accent))
                                .cursor_pointer()
                                .hover(move |s| s.opacity(0.9))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.focus_handle.focus(window, cx);
                                    view.open_adopt_launcher(session_id.clone(), cwd.clone());
                                    cx.notify();
                                }))
                                .child("Add to Team"),
                        )
                    })
                    .when(vm.can_promote_lead, |row| {
                        let tid = promote_team_id.clone().unwrap_or_default();
                        let target = promote_target.clone();
                        row.child(
                            div()
                                .id("inspector-promote-btn")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgba(0xFBBF2422))
                                .border_1()
                                .border_color(rgb(chrome.accent_gold))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(chrome.accent_gold))
                                .cursor_pointer()
                                .hover(move |s| s.opacity(0.9))
                                .on_click(cx.listener(move |view, _, _window, cx| {
                                    view.backend.send(BackendCommand::PromoteLead {
                                        team_id: tid.clone(),
                                        target: target.clone(),
                                    });
                                    cx.notify();
                                }))
                                .child("★ Promote Lead"),
                        )
                    })
                    .child(
                        div()
                            .id("inspector-kill-btn")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(0xF8717122))
                            .border_1()
                            .border_color(rgb(chrome.accent_red))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.accent_red))
                            .cursor_pointer()
                            .hover(move |s| s.opacity(0.9))
                            .on_click(cx.listener(move |view, _, _window, cx| {
                                if running {
                                    view.send_kill_session(kill_id.clone());
                                } else {
                                    view.backend.send(BackendCommand::Remove {
                                        target: kill_id.clone(),
                                        force: false,
                                    });
                                }
                                cx.notify();
                            }))
                            .child(if running { "Kill" } else { "Remove" }),
                    ),
            )
            // Audit timeline.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.text_secondary))
                            .child(format!("STATUS TIMELINE ({})", vm.timeline.len())),
                    )
                    .when(timeline_rows.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .child("No persisted audit events yet."),
                        )
                    })
                    .children(timeline_rows),
            )
    }

    fn render_history_drawer(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let drawer = &self.state.history;
        let active_tab = drawer.tab;
        let query_display = if drawer.query.is_empty() {
            if drawer.search_focused {
                "▏ Search by name, agent, team, hash, or path...".to_owned()
            } else {
                "Search by name, agent, team, hash, or path...".to_owned()
            }
        } else if drawer.search_focused {
            format!("{}▏", drawer.query)
        } else {
            drawer.query.clone()
        };

        let list_content: Vec<Div> = match active_tab {
            HistoryTab::Sessions => {
                let sessions = drawer.filtered_sessions(&self.state.registry);
                sessions
                    .into_iter()
                    .take(60)
                    .map(|rec| {
                        let visual = self.state.agent_visual_for_record(rec);
                        let sid = rec.id.as_str().to_owned();
                        let revive_sid = sid.clone();
                        let title = rec.name.clone().unwrap_or_else(|| short_session_id(&sid));
                        let team_badge = rec
                            .meta
                            .team_name
                            .clone()
                            .or_else(|| rec.meta.team_id.clone());
                        let hash_preview = rec
                            .meta
                            .agent_session_hash
                            .as_deref()
                            .map(|h| format!("hash: {}", short_session_id(h)));
                        let is_live = self
                            .state
                            .session_by_id(&sid)
                            .is_some_and(|s| !s.process.is_exited());

                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.border))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .child(render_agent_badge(&visual))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(chrome.text_primary))
                                                    .child(title),
                                            )
                                            .when(rec.meta.role == TeamRole::Lead, |row| {
                                                row.child(render_lead_badge())
                                            })
                                            .when_some(team_badge, |row, t| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(rgb(chrome.bg_elevated))
                                                        .border_1()
                                                        .border_color(rgb(chrome.border))
                                                        .text_xs()
                                                        .text_color(rgb(chrome.text_secondary))
                                                        .child(t),
                                                )
                                            })
                                            .when(is_live, |row| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(rgba(0x34D39922))
                                                        .text_xs()
                                                        .text_color(rgb(chrome.accent_emerald))
                                                        .child("LIVE"),
                                                )
                                            }),
                                    )
                                    .child(
                                        self.apply_mono_font(div())
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(rgb(chrome.text_muted))
                                            .child(rec.cwd.clone())
                                            .when_some(hash_preview, |row, hp| {
                                                row.child(
                                                    div()
                                                        .text_color(rgb(chrome.accent_emerald))
                                                        .child(hp),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "hist-revive-s-{sid}"
                                    ))))
                                    .flex_none()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgba(0x34D39924))
                                    .border_1()
                                    .border_color(rgb(chrome.accent_emerald))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.accent_emerald))
                                    .cursor_pointer()
                                    .hover(move |s| s.opacity(0.9))
                                    .on_click(cx.listener(move |view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.backend.send(BackendCommand::ReviveSession {
                                            session_id: revive_sid.clone(),
                                        });
                                        cx.notify();
                                    }))
                                    .child("Revive"),
                            )
                    })
                    .collect()
            }
            HistoryTab::Teams => {
                let teams = drawer.filtered_teams();
                teams
                    .into_iter()
                    .take(60)
                    .map(|team| {
                        let tid = team.team_id.clone();
                        let revive_tid = tid.clone();
                        let member_count = team.member_session_ids.len();

                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.border))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(chrome.text_primary))
                                                    .child(team.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rgb(chrome.bg_elevated))
                                                    .border_1()
                                                    .border_color(rgb(chrome.border))
                                                    .text_xs()
                                                    .text_color(rgb(chrome.accent))
                                                    .child(format!("{member_count} members")),
                                            ),
                                    )
                                    .child(
                                        self.apply_mono_font(div())
                                            .text_xs()
                                            .text_color(rgb(chrome.text_muted))
                                            .child(team.cwd.clone()),
                                    )
                                    .when_some(team.notes.clone(), |col, notes| {
                                        col.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(chrome.text_secondary))
                                                .child(notes),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "hist-revive-t-{tid}"
                                    ))))
                                    .flex_none()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgba(chrome.sky_tint(0x24)))
                                    .border_1()
                                    .border_color(rgb(chrome.accent))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(chrome.accent))
                                    .cursor_pointer()
                                    .hover(move |s| s.opacity(0.9))
                                    .on_click(cx.listener(move |view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.backend.send(BackendCommand::ReviveTeam {
                                            team_id: revive_tid.clone(),
                                        });
                                        cx.notify();
                                    }))
                                    .child("Revive Team"),
                            )
                    })
                    .collect()
            }
        };

        let is_empty = list_content.is_empty();

        div()
            .id("history-drawer-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(chrome.overlay_scrim))
            .occlude()
            .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
            .flex()
            .flex_row()
            .justify_end()
            .on_click(cx.listener(|view, _, window, cx| {
                view.state.history.close();
                view.focus_handle.focus(window, cx);
                cx.notify();
            }))
            .child(with_hit_target(
                div()
                    .id("history-drawer-panel")
                    .debug_selector(|| "history-drawer-panel".to_owned())
                    .w(px(620.0))
                    .max_w_full()
                    .h_full()
                    .bg(rgb(chrome.bg_elevated))
                    .border_l_1()
                    .border_color(rgb(chrome.border))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Drawer header.
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(chrome.border))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(chrome.text_primary))
                                            .child("Agent History & Team Revive"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(chrome.text_muted))
                                            .child("Tab switch · Type to filter · Esc close"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(with_hit_target(
                                        div()
                                            .id("history-refresh-btn")
                                            .debug_selector(|| "history-refresh-btn".to_owned())
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(chrome.bg_input))
                                            .border_1()
                                            .border_color(rgb(chrome.border))
                                            .text_xs()
                                            .text_color(rgb(chrome.text_secondary))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|view, _, _window, cx| {
                                                cx.stop_propagation();
                                                view.state.history.loading = true;
                                                view.backend.send(BackendCommand::RefreshHistory);
                                                cx.notify();
                                            }))
                                            .child("Refresh"),
                                        "history-refresh-btn",
                                    ))
                                    .child(with_hit_target(
                                        div()
                                            .id("history-close-btn")
                                            .debug_selector(|| "history-close-btn".to_owned())
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(chrome.bg_input))
                                            .border_1()
                                            .border_color(rgb(chrome.border))
                                            .text_xs()
                                            .text_color(rgb(chrome.text_secondary))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                cx.stop_propagation();
                                                view.state.history.close();
                                                view.focus_handle.focus(window, cx);
                                                cx.notify();
                                            }))
                                            .child("Close"),
                                        "history-close-btn",
                                    )),
                            ),
                    )
                    // Tabs + Search bar.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .border_b_1()
                            .border_color(rgb(chrome.border_subtle))
                            .child(div().flex().flex_row().items_center().gap_2().children(
                                HistoryTab::ALL.into_iter().map(|tab| {
                                    let selected = tab == active_tab;
                                    let count = match tab {
                                        HistoryTab::Sessions => drawer.sessions.len(),
                                        HistoryTab::Teams => drawer.teams.len(),
                                    };
                                    let tab_selector = format!("hist-tab-{}", tab.label());
                                    with_hit_target(
                                        div()
                                            .id(ElementId::Name(SharedString::from(
                                                tab_selector.clone(),
                                            )))
                                            .debug_selector({
                                                let tab_selector = tab_selector.clone();
                                                move || tab_selector.clone()
                                            })
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(if selected {
                                                rgb(chrome.accent)
                                            } else {
                                                rgb(chrome.border)
                                            })
                                            .bg(if selected {
                                                rgb(chrome.bg_active)
                                            } else {
                                                rgb(chrome.bg_input)
                                            })
                                            .text_xs()
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if selected {
                                                rgb(chrome.accent)
                                            } else {
                                                rgb(chrome.text_secondary)
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |view, _, _window, cx| {
                                                cx.stop_propagation();
                                                view.state.history.tab = tab;
                                                cx.notify();
                                            }))
                                            .child(format!("{} ({count})", tab.label())),
                                        tab_selector,
                                    )
                                }),
                            ))
                            .child(with_hit_target(
                                self.apply_mono_font(div())
                                    .id("history-search-input")
                                    .debug_selector(|| "history-search-input".to_owned())
                                    .h(px(32.0))
                                    .px_3()
                                    .rounded_md()
                                    .bg(rgb(chrome.bg_input))
                                    .border_1()
                                    .border_color(if drawer.search_focused {
                                        rgb(chrome.accent)
                                    } else {
                                        rgb(chrome.border)
                                    })
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_xs()
                                    .text_color(if drawer.query.is_empty() {
                                        rgb(chrome.text_muted)
                                    } else {
                                        rgb(chrome.text_primary)
                                    })
                                    .cursor_text()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.state.history.search_focused = true;
                                        cx.notify();
                                    }))
                                    .child(query_display),
                                "history-search-input",
                            )),
                    )
                    // Results list.
                    .child(
                        div()
                            .id("history-results-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .when(drawer.loading, |list| {
                                list.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(chrome.text_muted))
                                        .child("Loading persisted history..."),
                                )
                            })
                            .when(!drawer.loading && is_empty, |list| {
                                list.child(
                                    div()
                                        .p_4()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(chrome.border_subtle))
                                        .text_xs()
                                        .text_color(rgb(chrome.text_muted))
                                        .child("No matching historical records."),
                                )
                            })
                            .children(list_content),
                    )
                    // Feedback banner inside drawer.
                    .when_some(self.state.status_banner.clone(), |panel, banner| {
                        panel.child(
                            div()
                                .px_4()
                                .py_2()
                                .border_t_1()
                                .border_color(rgb(chrome.border))
                                .bg(rgb(chrome.bg_surface))
                                .text_xs()
                                .text_color(rgb(chrome.accent_emerald))
                                .child(banner),
                        )
                    }),
                "history-drawer-panel",
            ))
    }

    fn render_quick_reply_bar(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let focused = self.state.quick_reply_focused;
        let has_text = !self.state.quick_reply.is_empty();
        let display = if has_text {
            if focused {
                format!("{}▏", self.state.quick_reply)
            } else {
                self.state.quick_reply.clone()
            }
        } else if focused {
            "▏ Type quick reply and press Enter (Esc returns to terminal)...".to_owned()
        } else {
            "Quick reply to focused session (click to type, Enter to send, Esc for terminal)..."
                .to_owned()
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(44.0))
            .px_3()
            .bg(rgb(chrome.bg_elevated))
            .border_t_1()
            .border_color(rgb(chrome.border))
            .child(with_hit_target(
                self.apply_mono_font(div())
                    .id("quick-reply-input")
                    .debug_selector(|| "quick-reply-input".to_owned())
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(28.0))
                    .px_3()
                    .rounded_md()
                    .bg(rgb(chrome.bg_input))
                    .border_1()
                    .border_color(if focused {
                        rgb(chrome.accent)
                    } else {
                        rgb(chrome.border)
                    })
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .text_color(if has_text {
                        rgb(chrome.text_primary)
                    } else {
                        rgb(chrome.text_muted)
                    })
                    .cursor_text()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.state.clear_text_focus();
                        view.state.quick_reply_focused = true;
                        cx.notify();
                    }))
                    .child(display),
                "quick-reply-input",
            ))
            .child(with_hit_target(
                div()
                    .id("quick-reply-send-btn")
                    .debug_selector(|| "quick-reply-send-btn".to_owned())
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(if has_text {
                        rgb(chrome.accent)
                    } else {
                        rgb(chrome.bg_input)
                    })
                    .border_1()
                    .border_color(if has_text {
                        rgb(chrome.accent)
                    } else {
                        rgb(chrome.border)
                    })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if has_text {
                        rgb(chrome.bg_canvas)
                    } else {
                        rgb(chrome.text_muted)
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.submit_quick_reply();
                        cx.notify();
                    }))
                    .child("Send"),
                "quick-reply-send-btn",
            ))
            .when_some(self.state.status_banner.clone(), |bar, banner| {
                bar.child(
                    div()
                        .max_w(px(if compact { 110.0 } else { 280.0 }))
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(banner),
                )
            })
    }
}

impl Focusable for WellsAppView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for WellsAppView {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        if self.pending_media_paste.is_some() {
            return false;
        }
        self.term_search.open
            || self.palette.open
            || self.space_modal.open
            || self.tab_rename_modal.open
            || self.launcher.open
            || self.state.history.open
            || self.state.banner_reply_focused
            || self.state.quick_reply_focused
            || terminal_input_target(&self.state, &self.surface).is_some()
    }

    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, clamped) = self.ime.text_for_utf16_range(range)?;
        *adjusted_range = Some(clamped);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.ime.selected_range_utf16(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.ime.marked_range_utf16()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.is_composing() {
            self.ime.unmark();
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let committed = self.ime.commit(text);
        if !committed.is_empty() {
            self.commit_ime_text(&committed);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime.set_marked(new_text, new_selected_range);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.surface.is_terminal() && !self.term_search.open && !self.palette.open {
            let pane_id = self.state.layout.focused_pane_id();
            if let Some(rt) = self.panes.get(&pane_id) {
                let pane_bounds = rt.scroll_handle.bounds();
                if pane_bounds.size.width.as_f32() > 0.0 && pane_bounds.size.height.as_f32() > 0.0 {
                    let (cursor_row, cursor_col) = rt.grid.cursor_pos();
                    let hist_len = if rt.grid.alternate_screen() {
                        0
                    } else {
                        rt.grid
                            .rendered_line_count()
                            .saturating_sub(usize::from(rt.grid.size().1))
                    };
                    let total_row = hist_len + usize::from(cursor_row);
                    let offset_y = rt.scroll_handle.offset().y.as_f32();
                    let x = pane_bounds.origin.x.as_f32()
                        + TERMINAL_PADDING_PX
                        + f32::from(cursor_col) * self.terminal_char_width;
                    let y = pane_bounds.origin.y.as_f32()
                        + TERMINAL_PADDING_PX
                        + total_row as f32 * self.terminal_line_height
                        + offset_y;
                    return Some(Bounds::new(
                        point(px(x), px(y)),
                        size(
                            px(self.terminal_char_width.max(8.0)),
                            px(self.terminal_line_height.max(14.0)),
                        ),
                    ));
                }
            }
        }
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(48.0),
                element_bounds.origin.y + px(48.0),
            ),
            size(px(8.0), px(self.terminal_line_height.max(16.0))),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for WellsAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_is_focused = window.is_window_active();
        if self.preferences_metrics_dirty {
            self.apply_active_preferences(window);
        }
        self.ensure_pane_runtimes();
        self.split_bounds.borrow_mut().clear();
        self.tab_bounds.borrow_mut().clear();
        clear_hit_targets();

        let palette = self.theme();
        let window_bounds = window.bounds();
        let window_width = window_bounds.size.width.as_f32();
        let window_height = window_bounds.size.height.as_f32();
        let compact = self.state.layout.compact_mode || window_width < 720.0;
        let settings_modal = self.settings_open.then(|| self.render_settings(cx));
        let teams = team_model::teams(&self.state, &self.native_activity);
        let terminal_visible = self.surface.is_terminal();
        let terminal_or_team = if terminal_visible {
            let needs_you = self.state.needs_you_queue();
            let active_needs_you = needs_you.get(
                self.state
                    .banner_selected_index
                    .min(needs_you.len().saturating_sub(1)),
            );
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .when_some(active_needs_you, |body, item| {
                    body.child(self.render_needs_you_banner(item.clone(), needs_you.len(), cx))
                })
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .child(self.render_workspace_panes(window_width, window_height, cx))
                                .child(self.render_quick_reply_bar(compact, cx)),
                        )
                        .when(self.state.layout.inspector_open, |row| {
                            row.child(self.render_inspector_panel(cx))
                        }),
                )
        } else {
            self.render_team_surface(&teams, cx)
        };

        let ime_view = cx.entity();
        let ime_focus = self.focus_handle.clone();
        div()
            .id("wells-app-root")
            .relative()
            .size_full()
            .flex()
            .bg(rgb(palette.bg_canvas))
            .text_color(rgb(palette.text_primary))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.peek.dismiss_if_unpinned() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(Self::handle_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_root_mouse_up))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &ime_focus,
                            ElementInputHandler::new(bounds, ime_view),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .when(self.state.layout.sidebar_visible, |root| {
                root.child(self.render_team_sidebar(&teams, compact, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.render_workspace_tabs_bar(compact, cx))
                    .child(terminal_or_team)
                    .when(!terminal_visible, |body| {
                        body.child(self.render_workspace_status(compact))
                    }),
            )
            .when(self.state.history.open, |root| {
                root.child(self.render_history_drawer(cx))
            })
            .when(self.palette.open, |root| {
                root.child(
                    workspace_overlay("palette-overlay").child(self.render_palette(&teams, cx)),
                )
            })
            .when(self.skill_open, |root| {
                root.child(workspace_overlay("skill-overlay").child(self.render_skill_guide(cx)))
            })
            .when_some(settings_modal, |root, settings| {
                root.child(workspace_overlay("settings-overlay").child(settings))
            })
            .when(self.space_modal.open, |root| {
                root.child(workspace_overlay("space-overlay").child(self.render_space_modal(cx)))
            })
            .when(self.tab_rename_modal.open, |root| {
                root.child(
                    workspace_overlay("tab-rename-overlay").child(self.render_tab_rename_modal(cx)),
                )
            })
            .when(self.agents_panel.open, |root| {
                root.child(self.render_agents_panel(&teams, cx))
            })
            .when(self.launcher.open, |root| {
                root.child(self.render_launcher(cx))
            })
    }
}

fn terminal_input_target(state: &AppState, surface: &Surface) -> Option<PaneId> {
    let pane_id = state.layout.focused_pane_id();
    let expected = state.layout.session_for_pane(pane_id)?;
    (surface.is_terminal() && state.live_panes.get(&pane_id).map(String::as_str) == Some(expected))
        .then_some(pane_id)
}

fn render_agent_badge(agent: &AgentVisual) -> Div {
    let bg_rgba = (agent.accent_rgb << 8) | 0x26;
    let border_rgba = (agent.accent_rgb << 8) | 0x77;
    div()
        .flex_none()
        .px(px(5.0))
        .py(px(1.0))
        .rounded_sm()
        .bg(rgba(bg_rgba))
        .border_1()
        .border_color(rgba(border_rgba))
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(agent.accent_rgb))
        .child(format!("{} {}", agent.icon_glyph, agent.short_code))
}

fn render_lead_badge() -> Div {
    div()
        .flex_none()
        .px(px(5.0))
        .py(px(1.0))
        .rounded_sm()
        .bg(rgba(0xFBBF2426))
        .border_1()
        .border_color(rgba(0xFBBF2488))
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(COLOR_ACCENT_GOLD))
        .child("★ LEAD")
}

fn session_state_badge(session: &SessionInfo) -> (&'static str, u32) {
    if session.process.is_exited() {
        return ("Exited", COLOR_TEXT_MUTED);
    }
    match session.status.state {
        AgentState::Blocked => ("Needs You", COLOR_ACCENT_AMBER),
        AgentState::Error => ("Error", COLOR_ACCENT_RED),
        AgentState::Working => ("Working", COLOR_ACCENT_SKY),
        AgentState::Done => ("Done", COLOR_ACCENT_EMERALD),
        AgentState::Idle => ("Idle", COLOR_TEXT_SECONDARY),
    }
}

fn short_session_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn workspace_tab_label(title: Option<&str>, session_name: Option<&str>, index: usize) -> String {
    title
        .filter(|title| !title.trim().is_empty())
        .or_else(|| session_name.filter(|name| !name.trim().is_empty()))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Terminal {index}"))
}

/// Returns `true` when GPUI's scroll container is positioned at the bottom.
///
/// In GPUI 0.3.0, `ScrollHandle::offset().y` is `<= 0.0` (`0.0` at the top, `-max_y` at the
/// bottom) while `ScrollHandle::max_offset().y` is `>= 0.0`.
pub(crate) fn is_scrolled_to_bottom(offset_y: f32, max_y: f32) -> bool {
    max_y <= 0.5 || offset_y <= -max_y + 4.0
}

#[cfg(test)]
mod tests {
    use super::{
        AppState, Surface, TITLEBAR_DOUBLE_CLICK_DISPATCHES, WellsAppView, is_scrolled_to_bottom,
        terminal_input_target, workspace_tab_label,
    };
    use crate::WorkspaceLayout;

    #[test]
    fn workspace_tabs_use_human_fallback_labels() {
        assert_eq!(workspace_tab_label(None, None, 1), "Terminal 1");
        assert_eq!(workspace_tab_label(None, Some(" "), 2), "Terminal 2");
        assert_eq!(
            workspace_tab_label(Some("Review"), Some("Claude"), 2),
            "Review"
        );
        assert_eq!(workspace_tab_label(None, Some("Claude"), 2), "Claude");
    }
    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
        TestAppContext, point, px,
    };
    use wells_core::RuntimePaths;
    use wells_protocol::{SessionId, SessionInfo};
    use wells_test_harness::TestSandbox;

    fn sandbox_paths(sandbox: &TestSandbox) -> RuntimePaths {
        let vars = sandbox.env_vars();
        RuntimePaths::resolve_with_env(Some(sandbox.socket_path()), 0, |key| vars.get(key).cloned())
            .expect("isolated runtime paths")
    }

    fn dispatch_mouse_click(cx: &mut gpui::VisualTestContext, x: f32, y: f32, click_count: usize) {
        let position = point(px(x), px(y));
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
        });
    }

    fn dispatch_mouse_down(cx: &mut gpui::VisualTestContext, x: f32, y: f32, click_count: usize) {
        cx.simulate_event(MouseDownEvent {
            position: point(px(x), px(y)),
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
    }

    #[gpui::test]
    fn titlebar_double_click_dispatches_on_blank_workspace_rows_and_single_click_does_not(
        cx: &mut TestAppContext,
    ) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let (view, cx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));

        // Use rendered bounds to target blank space after the terminal tab pill, so the test
        // stays valid as the tab bar layout changes. The test platform cannot perform native
        // zoom, but the handler counter proves actual GPUI event dispatch reached the callback.
        let tabs_bounds = cx
            .debug_bounds("terminal-tabs")
            .expect("terminal tabs bounds");
        let sidebar_bounds = cx
            .debug_bounds("workspace-titlebar")
            .expect("sidebar titlebar bounds");
        TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(|count| count.set(0));
        let initial_tabs = view.read_with(cx, |view, _| view.state.layout.tabs().len());
        dispatch_mouse_click(
            cx,
            tabs_bounds.origin.x.as_f32() + tabs_bounds.size.width.as_f32() - 4.0,
            tabs_bounds.origin.y.as_f32() + tabs_bounds.size.height.as_f32() / 2.0,
            1,
        );
        assert_eq!(
            TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(std::cell::Cell::get),
            0,
            "single click must not invoke the titlebar zoom handler"
        );
        dispatch_mouse_click(
            cx,
            tabs_bounds.origin.x.as_f32() + tabs_bounds.size.width.as_f32() - 4.0,
            tabs_bounds.origin.y.as_f32() + tabs_bounds.size.height.as_f32() / 2.0,
            2,
        );
        dispatch_mouse_click(
            cx,
            sidebar_bounds.origin.x.as_f32() + 50.0,
            sidebar_bounds.origin.y.as_f32() + sidebar_bounds.size.height.as_f32() / 2.0,
            2,
        );

        assert_eq!(
            view.read_with(cx, |view, _| view.state.layout.tabs().len()),
            initial_tabs,
            "blank titlebar clicks must not activate workspace actions"
        );
        assert!(!view.read_with(cx, |view, _| view.palette.open));
        assert!(view.read_with(cx, |view, _| view.state.layout.sidebar_visible));
        assert_eq!(
            TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(std::cell::Cell::get),
            2,
            "blank double clicks on terminal tabs and sidebar titlebar should reach the handler"
        );

        view.update(cx, |view, cx| {
            view.state.layout.new_tab(None);
            cx.notify();
        });
        let tab_bounds = cx.debug_bounds("ws-tab-pill").expect("tab pill bounds");
        let plus_bounds = cx
            .debug_bounds("ws-tab-new-btn")
            .expect("new tab button bounds");
        TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(|count| count.set(0));
        dispatch_mouse_down(
            cx,
            tab_bounds.origin.x.as_f32() + tab_bounds.size.width.as_f32() / 2.0,
            tab_bounds.origin.y.as_f32() + tab_bounds.size.height.as_f32() / 2.0,
            2,
        );
        dispatch_mouse_down(
            cx,
            plus_bounds.origin.x.as_f32() + plus_bounds.size.width.as_f32() / 2.0,
            plus_bounds.origin.y.as_f32() + plus_bounds.size.height.as_f32() / 2.0,
            2,
        );
        assert_eq!(
            TITLEBAR_DOUBLE_CLICK_DISPATCHES.with(std::cell::Cell::get),
            0,
            "tab pills and toolbar buttons must stop double-click propagation"
        );
    }

    #[test]
    fn terminal_input_requires_visible_and_current_live_pane() {
        let mut state = AppState::default();
        let pane = state.layout.focused_pane_id();
        state
            .layout
            .assign_session_to_pane(pane, Some("session".to_owned()));
        state.live_panes.insert(pane, "older-session".to_owned());
        assert_eq!(terminal_input_target(&state, &Surface::Terminal), None);

        state.live_panes.insert(pane, "session".to_owned());
        assert_eq!(
            terminal_input_target(&state, &Surface::Terminal),
            Some(pane)
        );
        for surface in [
            Surface::Dashboard("team".into()),
            Surface::Workflow("team".into()),
        ] {
            assert_eq!(terminal_input_target(&state, &surface), None);
        }
    }

    #[test]
    fn is_scrolled_to_bottom_respects_gpui_negative_offset_convention() {
        // Non-scrollable or sub-pixel max_y is always considered at bottom.
        assert!(is_scrolled_to_bottom(0.0, 0.0));
        assert!(is_scrolled_to_bottom(0.0, 0.5));
        assert!(is_scrolled_to_bottom(0.0, -1.0));

        // Scrollable viewport (max_y = 500.0): top (0.0) and middle (-250.0) are NOT at bottom.
        assert!(!is_scrolled_to_bottom(0.0, 500.0));
        assert!(!is_scrolled_to_bottom(-250.0, 500.0));
        assert!(!is_scrolled_to_bottom(-495.5, 500.0));

        // Within 4px tolerance of -max_y, exact bottom, and unclamped downward overshoot ARE at bottom.
        assert!(is_scrolled_to_bottom(-496.0, 500.0));
        assert!(is_scrolled_to_bottom(-500.0, 500.0));
        assert!(is_scrolled_to_bottom(-520.0, 500.0));
    }

    #[gpui::test]
    fn workspace_modal_uses_gpui_keyboard_dispatch_and_restores_terminal_surface(
        cx: &mut TestAppContext,
    ) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let (view, cx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));

        cx.simulate_click(point(px(190.0), px(21.0)), Modifiers::none());
        assert!(view.read_with(cx, |view, _| view.palette.open));
        view.update(cx, |view, _| {
            let pane = view.state.layout.focused_pane_id();
            view.state
                .layout
                .assign_session_to_pane(pane, Some("modal-wheel".into()));
            view.state.live_panes.insert(pane, "modal-wheel".into());
            view.panes
                .get_mut(&pane)
                .unwrap()
                .grid
                .feed(b"\x1b[?1000h\x1b[?1006h");
            pane
        });
        cx.simulate_event(ScrollEvent {
            position: point(px(650.0), px(300.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-5.0))),
            ..Default::default()
        });
        assert!(
            view.read_with(cx, |view, _| {
                view.palette.open && view.panes.values().all(|pane| pane.wheel_accum_y == 0.0)
            }),
            "modal wheel must not reach the underlying terminal"
        );
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |view, _| view.palette.open));
        assert!(view.read_with(cx, |view, _| view.surface.is_terminal()));

        cx.simulate_keystrokes("cmd-p");
        assert!(view.read_with(cx, |view, _| view.palette.open));
        cx.simulate_input("workspace");
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |view, _| view.palette.open));
        assert!(view.read_with(cx, |view, _| view.surface.is_terminal()));
        assert!(view.read_with(cx, |view, _| !view.state.quick_reply_focused
            && !view.state.banner_reply_focused
            && !view.state.history.search_focused));
    }

    #[gpui::test]
    fn settings_shortcut_isolated_and_escape_restores_terminal_input(cx: &mut TestAppContext) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let (view, cx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));

        cx.simulate_keystrokes("cmd-,");
        assert!(view.read_with(cx, |view, _| view.settings_open));
        let pane_count = view.read_with(cx, |view, _| view.state.layout.all_pane_ids().len());
        cx.simulate_keystrokes("cmd-d");
        assert_eq!(
            view.read_with(cx, |view, _| view.state.layout.all_pane_ids().len()),
            pane_count
        );
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |view, _| view.settings_open));
        cx.simulate_keystrokes("cmd-d");
        assert_eq!(
            view.read_with(cx, |view, _| view.state.layout.all_pane_ids().len()),
            pane_count + 1
        );
    }

    #[gpui::test]
    fn settings_gear_and_preference_clicks_persist_layout(cx: &mut TestAppContext) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let layout_path = sandbox.root_dir().join("layout.json");
        WorkspaceLayout::default()
            .save_to_path(&layout_path)
            .expect("initialize preferences");
        let (view, cx) = cx.add_window_view(|window, cx| {
            WellsAppView::new_for_ui_test(paths, Some(layout_path), window, cx)
        });

        let gear = cx
            .debug_bounds("workspace-settings")
            .expect("settings gear bounds");
        cx.simulate_click(gear.center(), Modifiers::none());
        assert!(view.read_with(cx, |view, _| view.settings_open));
        let sidebar = cx
            .debug_bounds("settings-sidebar")
            .expect("sidebar setting bounds");
        cx.simulate_click(sidebar.center(), Modifiers::none());
        assert!(!view.read_with(cx, |view, _| view.state.layout.sidebar_visible));
        let restored = WorkspaceLayout::load_from_path(&sandbox.root_dir().join("layout.json"));
        assert!(restored.persist);
        assert!(!restored.layout.sidebar_visible);
    }

    #[gpui::test]
    fn native_keyboard_shortcuts_dispatch_split_tab_and_agents_panel_actions(
        cx: &mut TestAppContext,
    ) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let (view, cx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));

        cx.simulate_keystrokes("cmd-d");
        assert_eq!(
            view.read_with(cx, |view, _| view.state.layout.all_pane_ids().len()),
            2
        );
        cx.simulate_keystrokes("cmd-w");
        assert_eq!(
            view.read_with(cx, |view, _| view.state.layout.all_pane_ids().len()),
            1
        );

        let removed_tab = view.update(cx, |view, _| {
            view.state.layout.new_tab(None);
            let (tab_id, _) = view.state.layout.new_tab(None);
            assert_eq!(view.state.layout.active_tab_index(), 2);
            tab_id
        });
        cx.simulate_keystrokes("cmd-shift-w");
        assert!(view.read_with(cx, |view, _| {
            view.state.layout.tabs().len() == 2
                && view.state.layout.active_tab_index() == 1
                && view
                    .state
                    .layout
                    .tabs()
                    .iter()
                    .all(|tab| tab.id != removed_tab)
        }));

        cx.simulate_keystrokes("cmd-shift-a");
        assert!(view.read_with(cx, |view, _| view.agents_panel.open));
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |view, _| view.agents_panel.open));
    }

    #[gpui::test]
    fn closing_a_session_tab_hides_sidebar_row_and_focusing_it_restores_the_row(
        cx: &mut TestAppContext,
    ) {
        let sandbox = TestSandbox::new().expect("test sandbox");
        let paths = sandbox_paths(&sandbox);
        let (view, cx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));
        let target = SessionInfo {
            id: SessionId("s-close-target".into()),
            address: None,
            name: Some("Close target".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["sh".into()],
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 10,
            process: wells_protocol::ProcessState::Running { pid: 1 },
            status: wells_protocol::AgentStatus::default(),
            meta: wells_protocol::SessionMeta::default(),
        };
        let other = SessionInfo {
            id: SessionId("s-other-tab".into()),
            address: None,
            name: Some("Other tab".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["sh".into()],
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 20,
            process: wells_protocol::ProcessState::Running { pid: 2 },
            status: wells_protocol::AgentStatus::default(),
            meta: wells_protocol::SessionMeta::default(),
        };
        view.update(cx, |view, _| {
            view.state.apply_sessions(vec![target, other]);
            let (_, target_pane) = view.state.layout.new_tab(None);
            view.state
                .layout
                .assign_session_to_pane(target_pane, Some("s-close-target".into()));
            let (other_tab_id, other_pane) = view.state.layout.new_tab(None);
            view.state
                .layout
                .assign_session_to_pane(other_pane, Some("s-other-tab".into()));
            assert!(view.state.layout.select_tab(1));
            assert_eq!(view.state.layout.tabs()[2].id, other_tab_id);
        });

        // Shift-Cmd-W closes the active tab while preserving the other session tab.
        cx.simulate_keystrokes("cmd-shift-w");
        assert!(view.read_with(cx, |view, _| {
            view.state.layout.tabs().len() == 2
                && view.state.layout.tabs()[1]
                    .root
                    .find_pane_by_session("s-other-tab")
                    .is_some()
                && view
                    .state
                    .layout
                    .is_sidebar_session_dismissed("s-close-target")
                && view
                    .state
                    .sidebar_sections()
                    .iter()
                    .flat_map(|section| section.rows.iter())
                    .all(|row| row.session_id != "s-close-target")
        }));

        view.update(cx, |view, _| {
            view.focus_session_in_workspace("s-close-target".into())
        });
        assert!(view.read_with(cx, |view, _| {
            !view
                .state
                .layout
                .is_sidebar_session_dismissed("s-close-target")
                && view.state.layout.tabs().len() == 3
                && view
                    .state
                    .sidebar_sections()
                    .iter()
                    .flat_map(|section| section.rows.iter())
                    .any(|row| row.session_id == "s-close-target")
                && view
                    .state
                    .layout
                    .tabs()
                    .iter()
                    .any(|tab| tab.root.find_pane_by_session("s-other-tab").is_some())
        }));

        // Cmd-W closes the focused target pane's tab after it has been reopened.
        cx.simulate_keystrokes("cmd-w");
        assert!(view.read_with(cx, |view, _| {
            view.state
                .layout
                .is_sidebar_session_dismissed("s-close-target")
                && view.state.layout.tabs().len() == 2
                && view
                    .state
                    .layout
                    .tabs()
                    .iter()
                    .any(|tab| tab.root.find_pane_by_session("s-other-tab").is_some())
                && view
                    .state
                    .sidebar_sections()
                    .iter()
                    .flat_map(|section| section.rows.iter())
                    .all(|row| row.session_id != "s-close-target")
        }));
    }
}

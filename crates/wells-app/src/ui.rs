//! Native macOS GPUI desktop view (`WellsAppView`) for `wells-app`.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, Div, ElementId, FocusHandle, Focusable, FontFallbacks, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollEvent,
    ScrollHandle, SharedString, Task, Window, WindowControlArea, div, font, point, prelude::*, px,
    rgb, rgba,
};
use wells_core::{RuntimePaths, now_epoch_ms};
use wells_protocol::{
    AgentState, DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, SessionId, SessionInfo, TeamRole,
};

use crate::backend::{AppBackend, BackendCommand, BackendEvent};
use crate::layout::{MAX_PANES, PaneMode, SessionFilter, WorkspaceLayout};
use crate::state::{
    AgentVisual, AppState, HistoryTab, InspectorViewModel, NeedsYouItem, SidebarMemberRow,
    format_wait_duration, note_live_pane,
};
use crate::terminal::{
    DEFAULT_BG_RGB, DEFAULT_FG_RGB, ENV_WELLS_FONT_FAMILY, SELECTION_BG_RGB, SelectionMode,
    TERMINAL_CELL_WIDTH_PX, TERMINAL_FONT_PX, TERMINAL_LINE_HEIGHT_PX, TERMINAL_PADDING_PX,
    TermCellPos, TermSelection, TerminalGrid, apply_selection_to_line, encode_keystroke,
    encode_mouse_wheel, encode_paste_for_mode, extract_selected_text, fit_terminal_cells,
    pixel_to_cell, select_terminal_fonts,
};

// Zed / Herdr inspired macOS Dark Slate palette.
const COLOR_BG_BASE: u32 = DEFAULT_BG_RGB; // #0D1117
const COLOR_BG_SIDEBAR: u32 = 0x121720;
const COLOR_BG_ELEVATED: u32 = 0x161D2A;
const COLOR_BG_CARD_HOVER: u32 = 0x1B2433;
const COLOR_BG_CARD_ACTIVE: u32 = 0x1D2A3D;
const COLOR_BG_INPUT: u32 = 0x0F1520;
const COLOR_BORDER: u32 = 0x212836;
const COLOR_BORDER_SUBTLE: u32 = 0x1B2230;

const COLOR_ACCENT_SKY: u32 = 0x38BDF8;
const COLOR_ACCENT_AMBER: u32 = 0xF59E0B;
const COLOR_ACCENT_RED: u32 = 0xF87171;
const COLOR_ACCENT_EMERALD: u32 = 0x34D399;
const COLOR_ACCENT_GOLD: u32 = 0xFBBF24;

const COLOR_TEXT_PRIMARY: u32 = DEFAULT_FG_RGB; // #E6EDF3
const COLOR_TEXT_SECONDARY: u32 = 0x8B949E;
const COLOR_TEXT_MUTED: u32 = 0x6E7681;

/// Width of the dockable right-side Agent Inspector panel.
const INSPECTOR_WIDTH: f32 = 320.0;

/// Polling cadence for draining [`AppBackend`] updates into GPUI (120 FPS responsive batching).
const BACKEND_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Root GPUI desktop view connecting Team Tabs, Needs You Banner, Team Hierarchy sidebar,
/// 1/2/4-pane terminal workspace, dockable Agent Inspector panel, and History Revive drawer
/// to [`AppBackend`].
pub struct WellsAppView {
    state: AppState,
    backend: AppBackend,
    layout_path: Option<PathBuf>,
    persist_layout: bool,
    panes: [TerminalGrid; MAX_PANES],
    attached_sessions: [Option<String>; MAX_PANES],
    pending_attach: [Option<String>; MAX_PANES],
    measured: [(u16, u16); MAX_PANES],
    scroll_handles: [ScrollHandle; MAX_PANES],
    follow_tail: [bool; MAX_PANES],
    wheel_accum_y: [f32; MAX_PANES],
    selections: [Option<TermSelection>; MAX_PANES],
    selecting_pane: Option<usize>,
    terminal_font_family: SharedString,
    terminal_font_fallbacks: FontFallbacks,
    terminal_char_width: f32,
    last_inspected_id: Option<String>,
    focus_handle: FocusHandle,
    _poll_task: Task<()>,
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
        let loaded = layout_path.as_deref().map(WorkspaceLayout::load_from_path);
        let (layout, persist_layout) = match loaded {
            Some(loaded) => (loaded.layout, loaded.persist),
            None => (WorkspaceLayout::default(), false),
        };
        let state = AppState::new(layout);
        let backend = AppBackend::start(paths);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let available_fonts = cx.text_system().all_font_names();
        let env_font_override = std::env::var(ENV_WELLS_FONT_FAMILY).ok();
        let (primary_font, fallback_fonts) =
            select_terminal_fonts(&available_fonts, env_font_override.as_deref());
        let terminal_font_family = SharedString::from(primary_font);
        let terminal_font_fallbacks = FontFallbacks::from_fonts(fallback_fonts);
        let mut mono_font = font(terminal_font_family.clone());
        mono_font.fallbacks = Some(terminal_font_fallbacks.clone());
        let mono_font_id = window.text_system().resolve_font(&mono_font);
        let terminal_char_width = window
            .text_system()
            .ch_advance(mono_font_id, px(TERMINAL_FONT_PX))
            .ok()
            .map(|width| width.as_f32())
            .filter(|width| width.is_finite() && (4.0..=24.0).contains(width))
            .unwrap_or(TERMINAL_CELL_WIDTH_PX);

        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BACKEND_POLL_INTERVAL).await;
                let alive = this
                    .update(cx, |view, cx| {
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

        Self {
            state,
            backend,
            layout_path,
            persist_layout,
            panes: std::array::from_fn(|_| TerminalGrid::default()),
            attached_sessions: std::array::from_fn(|_| None),
            pending_attach: std::array::from_fn(|_| None),
            measured: [(DEFAULT_COLS, DEFAULT_ROWS); MAX_PANES],
            scroll_handles: std::array::from_fn(|_| ScrollHandle::new()),
            follow_tail: [true; MAX_PANES],
            wheel_accum_y: [0.0; MAX_PANES],
            selections: [None; MAX_PANES],
            selecting_pane: None,
            terminal_font_family,
            terminal_font_fallbacks,
            terminal_char_width,
            last_inspected_id: None,
            focus_handle,
            _poll_task: poll_task,
        }
    }

    fn apply_mono_font<E: Styled>(&self, mut el: E) -> E {
        let text_style = el.text_style();
        text_style.font_family = Some(self.terminal_font_family.clone());
        text_style.font_fallbacks = Some(self.terminal_font_fallbacks.clone());
        el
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

    fn assign_and_attach(&mut self, pane: usize, session_id: String) {
        if pane >= MAX_PANES {
            return;
        }
        let already_live = self.attached_sessions[pane].as_deref() == Some(session_id.as_str())
            && self.state.layout.pane_sessions[pane].as_deref() == Some(session_id.as_str());
        self.state.layout.assign_session_to_pane(pane, &session_id);
        self.save_layout();
        self.request_inspector_refresh(false);
        if already_live {
            return;
        }
        self.clear_pane_interaction(pane);
        self.pending_attach[pane] = Some(session_id.clone());
        self.backend.send(BackendCommand::AttachPane {
            pane,
            target: session_id,
        });
    }

    fn focus_session_in_workspace(&mut self, session_id: String) {
        let visible = self.state.layout.visible_pane_count();
        for pane in 0..visible {
            if self.state.layout.pane_sessions[pane].as_deref() == Some(session_id.as_str()) {
                self.state.layout.focus_pane(pane);
                self.save_layout();
                self.request_inspector_refresh(false);
                return;
            }
        }
        let focused = self.state.layout.focused_pane;
        self.assign_and_attach(focused, session_id);
    }

    fn sync_pane_attachments(&mut self) {
        // Auto-select the highest-priority session into pane 0 if nothing is bound yet.
        if self.state.layout.pane_sessions[0].is_none()
            && let Some(first) = self.state.sessions.first()
        {
            self.state.layout.pane_sessions[0] = Some(first.id.as_str().to_owned());
        }

        let visible = self.state.layout.visible_pane_count();
        for pane in 0..MAX_PANES {
            if pane >= visible {
                self.pending_attach[pane] = None;
                if self.attached_sessions[pane].take().is_some() {
                    self.backend.send(BackendCommand::DetachPane { pane });
                }
                continue;
            }

            match self.state.layout.pane_sessions[pane].clone() {
                Some(target) => {
                    let live = self.attached_sessions[pane].as_deref() == Some(target.as_str());
                    let pending = self.pending_attach[pane].as_deref() == Some(target.as_str());
                    if !live && !pending {
                        self.pending_attach[pane] = Some(target.clone());
                        self.backend
                            .send(BackendCommand::AttachPane { pane, target });
                    }
                }
                None => {
                    self.pending_attach[pane] = None;
                    if self.attached_sessions[pane].take().is_some() {
                        self.backend.send(BackendCommand::DetachPane { pane });
                    }
                }
            }
        }
        self.request_inspector_refresh(false);
    }

    fn drain_backend_events(&mut self) -> bool {
        let mut changed = false;
        while let Some(event) = self.backend.try_recv() {
            changed = true;
            match event {
                BackendEvent::Connected(connected) => {
                    self.state.daemon_connected = connected;
                    if connected {
                        self.state.status_banner = Some("Connected to wells daemon".to_owned());
                    } else {
                        self.state.status_banner =
                            Some("Disconnected — reconnecting to wells daemon...".to_owned());
                        self.attached_sessions = std::array::from_fn(|_| None);
                        self.pending_attach = std::array::from_fn(|_| None);
                    }
                }
                BackendEvent::SessionsReplaced(sessions) => {
                    let cleared = self.state.apply_sessions(sessions);
                    for pane in cleared {
                        self.panes[pane].reset();
                        self.clear_pane_interaction(pane);
                        self.attached_sessions[pane] = None;
                        self.pending_attach[pane] = None;
                        self.backend.send(BackendCommand::DetachPane { pane });
                    }
                    self.sync_pane_attachments();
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
                    let cleared = self.state.apply_event(&daemon_event);
                    for pane in cleared {
                        self.panes[pane].reset();
                        self.clear_pane_interaction(pane);
                        self.attached_sessions[pane] = None;
                        self.pending_attach[pane] = None;
                        self.backend.send(BackendCommand::DetachPane { pane });
                    }
                    if let Some(id) = newly_spawned_id
                        && self.state.layout.active_session_id().is_none()
                    {
                        let focused = self.state.layout.focused_pane;
                        self.assign_and_attach(focused, id);
                    }
                    if touches_inspected && self.state.layout.inspector_open {
                        self.request_inspector_refresh(true);
                    }
                }
                BackendEvent::HistoryLoaded { sessions, teams } => {
                    self.state.history.apply_loaded(sessions, teams);
                }
                BackendEvent::InspectorLoaded(data) => {
                    self.state.inspector_cache = Some(data);
                }
                BackendEvent::PaneSnapshot {
                    pane,
                    session_id,
                    bytes,
                    scrollback_lines,
                } => {
                    self.accept_snapshot(pane, &session_id, &bytes, &scrollback_lines);
                }
                BackendEvent::PaneOutput {
                    pane,
                    session_id,
                    bytes,
                } => {
                    if pane < MAX_PANES
                        && self.attached_sessions[pane].as_deref() == Some(session_id.as_str())
                        && self.state.layout.pane_sessions[pane].as_deref()
                            == Some(session_id.as_str())
                    {
                        let was_alt = self.panes[pane].alternate_screen();
                        self.panes[pane].feed(&bytes);
                        let is_alt = self.panes[pane].alternate_screen();
                        if was_alt != is_alt {
                            self.clear_pane_interaction(pane);
                            self.follow_tail[pane] = true;
                            if is_alt {
                                self.scroll_handles[pane].set_offset(point(px(0.0), px(0.0)));
                            } else {
                                self.follow_output(pane);
                            }
                        } else if !is_alt {
                            self.follow_output(pane);
                        }
                    }
                }
                BackendEvent::PaneDetached { pane, session_id } => {
                    if pane < MAX_PANES
                        && self.attached_sessions[pane].as_deref() == Some(session_id.as_str())
                    {
                        self.attached_sessions[pane] = None;
                    }
                }
                BackendEvent::AttachFailed {
                    pane,
                    target,
                    message,
                } => {
                    if pane < MAX_PANES {
                        self.state.status_banner = Some(message);
                        if let Some(live) = self.attached_sessions[pane].clone() {
                            self.pending_attach[pane] = None;
                            if self.state.layout.pane_sessions[pane].as_deref()
                                != Some(live.as_str())
                            {
                                self.state.layout.pane_sessions[pane] = Some(live);
                                self.save_layout();
                            }
                        } else if self.state.layout.pane_sessions[pane].as_deref()
                            == Some(target.as_str())
                            || self.pending_attach[pane].as_deref() == Some(target.as_str())
                        {
                            self.pending_attach[pane] = Some(target);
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

    fn set_pane_mode(&mut self, mode: PaneMode) {
        self.state.layout.set_pane_mode(mode);
        // Auto-populate any newly revealed unassigned panes with visible sessions.
        let visible = self.state.layout.visible_pane_count();
        for pane in 0..visible {
            if self.state.layout.pane_sessions[pane].is_some() {
                continue;
            }
            if let Some(candidate) = self.state.filtered_sessions().into_iter().find(|s| {
                !self.state.layout.pane_sessions[..visible]
                    .iter()
                    .any(|slot| slot.as_deref() == Some(s.id.as_str()))
            }) {
                self.state.layout.pane_sessions[pane] = Some(candidate.id.as_str().to_owned());
            }
        }
        self.save_layout();
        self.sync_pane_attachments();
    }

    fn toggle_split(&mut self) {
        let next = if self.state.layout.pane_mode == PaneMode::Single {
            PaneMode::Split
        } else {
            PaneMode::Single
        };
        self.set_pane_mode(next);
    }

    fn toggle_inspector(&mut self) {
        self.state.layout.toggle_inspector();
        self.save_layout();
        if self.state.layout.inspector_open {
            self.request_inspector_refresh(true);
        }
    }

    fn toggle_history_drawer(&mut self) {
        if self.state.history.open {
            self.state.history.close();
        } else {
            self.state.clear_text_focus();
            self.state.new_session.close();
            self.state.history.open_drawer();
            self.state.history.loading = true;
            self.backend.send(BackendCommand::RefreshHistory);
        }
    }

    fn submit_new_session(&mut self) {
        let (name, command) = self.state.new_session.to_spawn_args();
        self.state.new_session.close();
        let pane = self.state.layout.focused_pane.min(MAX_PANES - 1);
        let (cols, rows) = self.measured[pane];
        self.backend.send(BackendCommand::Spawn {
            name,
            command,
            cols,
            rows,
        });
    }

    fn accept_snapshot(
        &mut self,
        pane: usize,
        session_id: &SessionId,
        bytes: &[u8],
        scrollback_lines: &[String],
    ) {
        if !note_live_pane(
            &mut self.attached_sessions,
            &self.state.layout.pane_sessions,
            pane,
            session_id.as_str(),
        ) {
            return;
        }
        self.pending_attach[pane] = None;
        self.clear_pane_interaction(pane);
        self.panes[pane].reset();
        self.panes[pane].feed(bytes);
        if self.panes[pane].alternate_screen() {
            self.scroll_handles[pane].set_offset(point(px(0.0), px(0.0)));
            self.follow_tail[pane] = true;
        } else {
            self.panes[pane].seed_scrollback_prefix(scrollback_lines);
            self.follow_tail[pane] = true;
            self.follow_output(pane);
        }
    }

    fn clear_pane_interaction(&mut self, pane: usize) {
        if pane < MAX_PANES {
            self.selections[pane] = None;
            self.wheel_accum_y[pane] = 0.0;
            if self.selecting_pane == Some(pane) {
                self.selecting_pane = None;
            }
        }
    }

    fn has_non_empty_selection(&self, pane: usize) -> bool {
        pane < MAX_PANES && self.selections[pane].is_some_and(|sel| !sel.is_empty())
    }

    fn pane_cell_from_window_pos(
        &self,
        pane: usize,
        pos: gpui::Point<gpui::Pixels>,
        round_col: bool,
    ) -> TermCellPos {
        let bounds = self.scroll_handles[pane].bounds();
        let local_x = (pos.x - bounds.origin.x).as_f32()
            + if round_col {
                self.terminal_char_width * 0.5
            } else {
                0.0
            };
        let local_y = (pos.y - bounds.origin.y).as_f32();
        let offset_y = self.scroll_handles[pane].offset().y.as_f32();
        let line_count = self.panes[pane].rendered_line_count();
        pixel_to_cell(
            local_x,
            local_y,
            TERMINAL_PADDING_PX,
            self.terminal_char_width,
            TERMINAL_LINE_HEIGHT_PX,
            offset_y,
            line_count,
        )
    }

    fn copy_pane_selection(&mut self, pane: usize, cx: &mut Context<Self>) -> bool {
        if pane >= MAX_PANES {
            return false;
        }
        let Some(sel) = self.selections[pane] else {
            return false;
        };
        if sel.is_empty() {
            return false;
        }
        let rendered = self.panes[pane].rendered_lines();
        let text = extract_selected_text(&rendered, &sel);
        if text.is_empty() {
            return false;
        }
        let char_count = text.chars().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.state.status_banner = Some(format!("Copied {char_count} chars"));
        true
    }

    fn select_all_in_pane(&mut self, pane: usize) -> bool {
        if pane >= MAX_PANES {
            return false;
        }
        let line_count = self.panes[pane].rendered_line_count();
        if line_count == 0 {
            return false;
        }
        self.selections[pane] = Some(TermSelection {
            anchor: TermCellPos { line: 0, col: 0 },
            focus: TermCellPos {
                line: line_count - 1,
                col: 0,
            },
            mode: SelectionMode::Line,
        });
        true
    }

    fn handle_terminal_scroll(&mut self, pane: usize, event: &ScrollEvent, cx: &mut Context<Self>) {
        if pane >= MAX_PANES {
            return;
        }
        // In GPUI 0.3.0 (`div.rs`), `scroll_offset.y += delta_y` where `0.0` is the top
        // (earlier lines) and `-max_y` is the bottom (latest lines), so `dy > 0.0` scrolls UP
        // and `dy < 0.0` scrolls DOWN.
        let dy = event
            .delta
            .pixel_delta(px(TERMINAL_LINE_HEIGHT_PX))
            .y
            .as_f32();

        if self.panes[pane].wants_pty_wheel() {
            if (dy > 0.0 && self.wheel_accum_y[pane] < 0.0)
                || (dy < 0.0 && self.wheel_accum_y[pane] > 0.0)
            {
                self.wheel_accum_y[pane] = 0.0;
            }
            self.wheel_accum_y[pane] += dy;

            let step = TERMINAL_LINE_HEIGHT_PX;
            let raw_ticks = (self.wheel_accum_y[pane].abs() / step).floor() as usize;
            if raw_ticks > 0 {
                let scroll_up = self.wheel_accum_y[pane] > 0.0;
                let consumed = raw_ticks as f32 * step;
                if scroll_up {
                    self.wheel_accum_y[pane] -= consumed;
                } else {
                    self.wheel_accum_y[pane] += consumed;
                }
                let ticks = raw_ticks.min(6);
                let bounds = self.scroll_handles[pane].bounds();
                let local_x = (event.position.x - bounds.origin.x).as_f32();
                let local_y = (event.position.y - bounds.origin.y).as_f32();
                let (cols, rows) = self.panes[pane].size();
                let col_0 = ((local_x - TERMINAL_PADDING_PX).max(0.0) / self.terminal_char_width)
                    .floor() as u16;
                let row_0 = ((local_y - TERMINAL_PADDING_PX).max(0.0) / TERMINAL_LINE_HEIGHT_PX)
                    .floor() as u16;
                let col_1 = col_0.min(cols.saturating_sub(1)).saturating_add(1);
                let row_1 = row_0.min(rows.saturating_sub(1)).saturating_add(1);
                if let Some(bytes) = encode_mouse_wheel(
                    self.panes[pane].mouse_protocol_mode(),
                    self.panes[pane].mouse_protocol_encoding(),
                    self.panes[pane].alternate_screen(),
                    self.panes[pane].application_cursor(),
                    scroll_up,
                    col_1,
                    row_1,
                    ticks,
                ) {
                    self.backend
                        .send(BackendCommand::SendRawInput { pane, bytes });
                }
            }
            cx.stop_propagation();
            return;
        }

        // Normal screen: GPUI's built-in `overflow_y_scroll` handler already updated
        // `scroll_handles[pane].offset().y += dy` before this listener ran.
        let offset_y = self.scroll_handles[pane].offset().y.as_f32();
        let max_y = self.scroll_handles[pane].max_offset().y.as_f32();
        let at_bottom = if dy > 0.0 && max_y > 0.5 && offset_y > -max_y + 0.5 {
            false
        } else {
            is_scrolled_to_bottom(offset_y, max_y)
        };
        self.follow_tail[pane] = at_bottom;
        cx.notify();
    }

    fn handle_terminal_mouse_down(
        &mut self,
        pane: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if pane >= MAX_PANES {
            return;
        }
        self.focus_handle.focus(window, cx);
        self.state.clear_text_focus();
        self.state.layout.focus_pane(pane);
        self.save_layout();
        self.request_inspector_refresh(false);

        let mode = match event.click_count {
            0 | 1 => SelectionMode::Char,
            2 => SelectionMode::Word,
            _ => SelectionMode::Line,
        };
        let cell = self.pane_cell_from_window_pos(
            pane,
            event.position,
            matches!(mode, SelectionMode::Char),
        );
        self.selections[pane] = Some(TermSelection {
            anchor: cell,
            focus: cell,
            mode,
        });
        self.selecting_pane = Some(pane);
        cx.notify();
    }

    fn handle_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.selecting_pane else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting_pane = None;
            if self.selections[pane].is_some_and(|sel| sel.is_empty()) {
                self.selections[pane] = None;
            }
            cx.notify();
            return;
        }
        if let Some(mut sel) = self.selections[pane] {
            let next_focus = self.pane_cell_from_window_pos(
                pane,
                event.position,
                matches!(sel.mode, SelectionMode::Char),
            );
            if sel.focus != next_focus {
                sel.focus = next_focus;
                self.selections[pane] = Some(sel);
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
        let Some(pane) = self.selecting_pane.take() else {
            return;
        };
        if self.selections[pane].is_some_and(|sel| sel.is_empty()) {
            self.selections[pane] = None;
        }
        cx.notify();
    }

    fn follow_output(&mut self, pane: usize) {
        if pane < MAX_PANES && self.follow_tail[pane] {
            self.scroll_handles[pane].scroll_to_bottom();
        }
    }

    fn snap_pane_to_bottom(&mut self, pane: usize) -> bool {
        if pane >= MAX_PANES {
            return false;
        }
        let changed = !self.follow_tail[pane];
        self.follow_tail[pane] = true;
        self.scroll_handles[pane].scroll_to_bottom();
        changed
    }

    fn scroll_pane_by_page(&mut self, pane: usize, direction_up: bool) {
        if pane >= MAX_PANES {
            return;
        }
        let page_rows = f32::from(self.measured[pane].1.saturating_sub(2).max(1));
        let page_px = page_rows * TERMINAL_LINE_HEIGHT_PX;
        let max_y = self.scroll_handles[pane].max_offset().y.as_f32().max(0.0);
        let cur = self.scroll_handles[pane].offset();
        let delta = if direction_up { page_px } else { -page_px };
        let next_y = (cur.y.as_f32() + delta).clamp(-max_y, 0.0);
        self.scroll_handles[pane].set_offset(point(cur.x, px(next_y)));
        self.follow_tail[pane] = is_scrolled_to_bottom(next_y, max_y);
    }

    fn apply_measured_size(&mut self, pane: usize, width_px: f32, height_px: f32) -> bool {
        if pane >= MAX_PANES {
            return false;
        }
        let Some((cols, rows)) = fit_terminal_cells(width_px, height_px) else {
            return false;
        };
        if self.measured[pane] == (cols, rows) {
            return false;
        }
        self.measured[pane] = (cols, rows);
        self.panes[pane].resize(cols, rows);
        self.backend
            .send(BackendCommand::Resize { pane, cols, rows });
        if self.follow_tail[pane] {
            self.scroll_handles[pane].scroll_to_bottom();
        }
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
        self.backend.send(BackendCommand::QuickReply {
            target: item.session_id,
            text,
            no_enter: false,
        });
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let key_char = ks.key_char.as_deref();
        let cmd = ks.modifiers.platform;
        let ctrl = ks.modifiers.control;
        let alt = ks.modifiers.alt;

        // macOS Command shortcuts.
        if cmd && !ctrl && !alt {
            match key.to_ascii_lowercase().as_str() {
                "n" => {
                    self.state.clear_text_focus();
                    self.state.history.close();
                    self.state.new_session.open_fresh();
                    cx.notify();
                    return;
                }
                "d" => {
                    self.toggle_split();
                    cx.notify();
                    return;
                }
                "g" => {
                    self.set_pane_mode(PaneMode::Grid);
                    cx.notify();
                    return;
                }
                "i" => {
                    self.toggle_inspector();
                    cx.notify();
                    return;
                }
                "h" => {
                    self.toggle_history_drawer();
                    cx.notify();
                    return;
                }
                "r" => {
                    self.backend.send(BackendCommand::Refresh);
                    self.backend.send(BackendCommand::RefreshHistory);
                    self.request_inspector_refresh(true);
                    self.state.status_banner = Some("Refreshing sessions & history...".to_owned());
                    cx.notify();
                    return;
                }
                "c" => {
                    let pane = self.state.layout.focused_pane;
                    if self.copy_pane_selection(pane, cx) {
                        cx.notify();
                    }
                    return;
                }
                "a" => {
                    if !self.state.new_session.open
                        && !self.state.history.open
                        && !self.state.banner_reply_focused
                        && !self.state.quick_reply_focused
                    {
                        let pane = self.state.layout.focused_pane;
                        if self.select_all_in_pane(pane) {
                            cx.notify();
                        }
                    }
                    return;
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let single_line = text.replace(['\r', '\n'], " ");
                        if self.state.new_session.open {
                            self.state.new_session.push_str(&single_line);
                        } else if self.state.history.open && self.state.history.search_focused {
                            self.state.history.push_str(&single_line);
                        } else if self.state.banner_reply_focused {
                            self.state.banner_reply_draft.push_str(&single_line);
                        } else if self.state.quick_reply_focused {
                            self.state.quick_reply.push_str(&single_line);
                        } else {
                            let pane = self.state.layout.focused_pane;
                            self.selections[pane] = None;
                            self.snap_pane_to_bottom(pane);
                            let bracketed = self.panes[pane].bracketed_paste();
                            self.backend.send(BackendCommand::SendRawInput {
                                pane,
                                bytes: encode_paste_for_mode(&text, bracketed),
                            });
                        }
                        cx.notify();
                    }
                    return;
                }
                _ => return,
            }
        }

        // `+ New Session` modal input handling.
        if self.state.new_session.open {
            match key.to_ascii_lowercase().as_str() {
                "escape" => self.state.new_session.close(),
                "tab" => self.state.new_session.toggle_focus(),
                "enter" | "return" => self.submit_new_session(),
                "backspace" => self.state.new_session.backspace(),
                "space" => self.state.new_session.push_str(" "),
                _ => {
                    if !ctrl
                        && !cmd
                        && let Some(ch) = key_char
                        && !ch.is_empty()
                        && !ch.chars().all(char::is_control)
                    {
                        self.state.new_session.push_str(ch);
                    }
                }
            }
            cx.notify();
            return;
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
            cx.notify();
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
            cx.notify();
            return;
        }

        // Keyboard scrollback navigation (`Shift+PageUp` / `Shift+PageDown`) on focused pane.
        if ks.modifiers.shift && !cmd && !ctrl && !alt {
            match key.to_ascii_lowercase().as_str() {
                "pageup" => {
                    let pane = self.state.layout.focused_pane;
                    self.scroll_pane_by_page(pane, true);
                    cx.notify();
                    return;
                }
                "pagedown" => {
                    let pane = self.state.layout.focused_pane;
                    self.scroll_pane_by_page(pane, false);
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Forward raw terminal keystrokes to the focused attached pane.
        if let Some(bytes) = encode_keystroke(key, key_char, ctrl, alt, cmd) {
            let pane = self.state.layout.focused_pane;
            let cleared_sel = self.selections[pane].take().is_some();
            let snapped = self.snap_pane_to_bottom(pane);
            self.backend
                .send(BackendCommand::SendRawInput { pane, bytes });
            if snapped || cleared_sel {
                cx.notify();
            }
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let counts = self.state.attention_counts();
        let connected = self.state.daemon_connected;
        let current_mode = self.state.layout.pane_mode;
        let inspector_open = self.state.layout.inspector_open;
        let history_open = self.state.history.open;

        div()
            .id("wells-titlebar")
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |event, window, _cx| {
                if event.click_count == 2 {
                    window.titlebar_double_click();
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(44.0))
            .pl(px(80.0))
            .pr_3()
            .bg(rgb(COLOR_BG_ELEVATED))
            .border_b_1()
            .border_color(rgb(COLOR_BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child("wells"),
                    )
                    .child(status_counter_pill(
                        format!("! {} Needs You", counts.blocked),
                        if counts.blocked > 0 {
                            COLOR_ACCENT_AMBER
                        } else {
                            COLOR_TEXT_MUTED
                        },
                        if counts.blocked > 0 {
                            rgba(0xF59E0B22)
                        } else {
                            rgba(0x21283666)
                        },
                    ))
                    .when(counts.error > 0, |row| {
                        row.child(status_counter_pill(
                            format!("x {} Error", counts.error),
                            COLOR_ACCENT_RED,
                            rgba(0xF8717122),
                        ))
                    })
                    .child(status_counter_pill(
                        format!("● {} Working", counts.working),
                        if counts.working > 0 {
                            COLOR_ACCENT_SKY
                        } else {
                            COLOR_TEXT_MUTED
                        },
                        if counts.working > 0 {
                            rgba(0x38BDF81F)
                        } else {
                            rgba(0x21283666)
                        },
                    ))
                    .child(status_counter_pill(
                        format!("✓ {} Done", counts.done),
                        if counts.done > 0 {
                            COLOR_ACCENT_EMERALD
                        } else {
                            COLOR_TEXT_MUTED
                        },
                        if counts.done > 0 {
                            rgba(0x34D3991F)
                        } else {
                            rgba(0x21283666)
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    // Layout mode segmented control: Single / Split / Grid 2x2.
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
                            .bg(rgb(COLOR_BG_INPUT))
                            .p(px(2.0))
                            .gap(px(2.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .children(PaneMode::ALL.into_iter().map(|mode| {
                                let active = mode == current_mode;
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "mode-{}",
                                        mode.label()
                                    ))))
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(if active {
                                        rgba(0x38BDF826)
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .text_xs()
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active {
                                        rgb(COLOR_ACCENT_SKY)
                                    } else {
                                        rgb(COLOR_TEXT_SECONDARY)
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.focus_handle.focus(window, cx);
                                        view.set_pane_mode(mode);
                                        cx.notify();
                                    }))
                                    .child(mode.label())
                            })),
                    )
                    // Inspector panel toggle button.
                    .child(
                        div()
                            .id("toolbar-inspector-btn")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(if inspector_open {
                                rgb(COLOR_ACCENT_SKY)
                            } else {
                                rgb(COLOR_BORDER)
                            })
                            .bg(if inspector_open {
                                rgba(0x38BDF824)
                            } else {
                                rgb(COLOR_BG_INPUT)
                            })
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if inspector_open {
                                rgb(COLOR_ACCENT_SKY)
                            } else {
                                rgb(COLOR_TEXT_SECONDARY)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.toggle_inspector();
                                cx.notify();
                            }))
                            .child("Inspector ⌘I"),
                    )
                    // History & Revive drawer toggle button.
                    .child(
                        div()
                            .id("toolbar-history-btn")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(if history_open {
                                rgb(COLOR_ACCENT_AMBER)
                            } else {
                                rgb(COLOR_BORDER)
                            })
                            .bg(if history_open {
                                rgba(0xF59E0B24)
                            } else {
                                rgb(COLOR_BG_INPUT)
                            })
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if history_open {
                                rgb(COLOR_ACCENT_AMBER)
                            } else {
                                rgb(COLOR_TEXT_SECONDARY)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.toggle_history_drawer();
                                cx.notify();
                            }))
                            .child("History ⌘H"),
                    )
                    .child(
                        div()
                            .id("toolbar-new-btn")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(COLOR_ACCENT_SKY))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_BG_BASE))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.state.clear_text_focus();
                                view.state.history.close();
                                view.state.new_session.open_fresh();
                                cx.notify();
                            }))
                            .child("+ New ⌘N"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .bg(if connected {
                                rgba(0x34D3991A)
                            } else {
                                rgba(0xF59E0B1A)
                            })
                            .border_1()
                            .border_color(if connected {
                                rgba(0x34D39944)
                            } else {
                                rgba(0xF59E0B44)
                            })
                            .text_xs()
                            .text_color(if connected {
                                rgb(COLOR_ACCENT_EMERALD)
                            } else {
                                rgb(COLOR_ACCENT_AMBER)
                            })
                            .child(if connected {
                                "● Live"
                            } else {
                                "○ Reconnecting"
                            }),
                    ),
            )
    }

    fn render_team_tabs_bar(&self, cx: &mut Context<Self>) -> Div {
        let tabs = self.state.team_tabs();
        let active_tab = self.state.layout.active_team_tab.as_deref();

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(34.0))
            .px_3()
            .bg(rgb(COLOR_BG_SIDEBAR))
            .border_b_1()
            .border_color(rgb(COLOR_BORDER))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .pr_2()
                    .child("TEAMS"),
            )
            .children(tabs.into_iter().map(|tab| {
                let selected = tab.team_id.as_deref() == active_tab;
                let tab_key = tab.team_id.clone().unwrap_or_else(|| "__all__".to_owned());
                let next_tab_value = tab.team_id.clone();

                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "team-tab-{tab_key}"
                    ))))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(3.0))
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        rgb(COLOR_ACCENT_SKY)
                    } else if tab.needs_you_count > 0 {
                        rgba(0xF59E0B55)
                    } else {
                        rgb(COLOR_BORDER_SUBTLE)
                    })
                    .bg(if selected {
                        rgb(COLOR_BG_CARD_ACTIVE)
                    } else {
                        rgb(COLOR_BG_ELEVATED)
                    })
                    .text_xs()
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected {
                        rgb(COLOR_ACCENT_SKY)
                    } else {
                        rgb(COLOR_TEXT_SECONDARY)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.state
                            .layout
                            .set_active_team_tab(next_tab_value.clone());
                        view.save_layout();
                        cx.notify();
                    }))
                    .when(tab.needs_you_count > 0, |pill| {
                        pill.child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgb(COLOR_ACCENT_AMBER)),
                        )
                    })
                    .child(tab.label)
                    .child(
                        div()
                            .px(px(4.0))
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_INPUT))
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child(format!("{}/{}", tab.running_count, tab.total_count)),
                    )
            }))
    }

    fn render_needs_you_banner(
        &self,
        item: NeedsYouItem,
        total: usize,
        cx: &mut Context<Self>,
    ) -> Div {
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
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ny-choice-{idx}-{label}"
                    ))))
                    .px_2()
                    .py(px(2.0))
                    .rounded_sm()
                    .bg(rgba(0xF59E0B2A))
                    .border_1()
                    .border_color(rgb(COLOR_ACCENT_AMBER))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_ACCENT_AMBER))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0xF59E0B44)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.backend.send(BackendCommand::QuickReply {
                            target: target.clone(),
                            text: reply_text.clone(),
                            no_enter: false,
                        });
                        cx.notify();
                    }))
                    .child(label)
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
                            .bg(rgb(COLOR_ACCENT_AMBER))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(COLOR_BG_BASE))
                            .child("NEEDS YOU"),
                    )
                    .when(total > 1, |row| {
                        row.child(
                            div()
                                .id("ny-cycle-btn")
                                .flex_none()
                                .px_2()
                                .py(px(2.0))
                                .rounded_sm()
                                .bg(rgb(COLOR_BG_INPUT))
                                .border_1()
                                .border_color(rgba(0xF59E0B66))
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_AMBER))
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
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child(item.display_name),
                    )
                    .when_some(item.team_name, |row, team| {
                        row.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(COLOR_BG_INPUT))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER))
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                .child(team),
                        )
                    })
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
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
                                .text_color(rgb(COLOR_ACCENT_AMBER))
                                .child("inferred"),
                        )
                    })
                    .child(
                        self.apply_mono_font(div())
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(COLOR_ACCENT_AMBER))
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
                    .child(
                        div()
                            .id("ny-focus-btn")
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_ELEVATED))
                            .border_1()
                            .border_color(rgb(COLOR_ACCENT_SKY))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(COLOR_ACCENT_SKY))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.state.clear_text_focus();
                                view.focus_session_in_workspace(focus_id.clone());
                                cx.notify();
                            }))
                            .child("Focus"),
                    )
                    .children(choice_buttons)
                    .child(
                        self.apply_mono_font(div())
                            .id("ny-reply-input")
                            .w(px(170.0))
                            .h(px(24.0))
                            .px_2()
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(if focused {
                                rgb(COLOR_ACCENT_AMBER)
                            } else {
                                rgb(COLOR_BORDER)
                            })
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(if has_draft {
                                rgb(COLOR_TEXT_PRIMARY)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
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
                    )
                    .child(
                        div()
                            .id("ny-reply-send-btn")
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(if has_draft {
                                rgb(COLOR_ACCENT_AMBER)
                            } else {
                                rgb(COLOR_BG_INPUT)
                            })
                            .border_1()
                            .border_color(if has_draft {
                                rgb(COLOR_ACCENT_AMBER)
                            } else {
                                rgb(COLOR_BORDER)
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if has_draft {
                                rgb(COLOR_BG_BASE)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.submit_banner_quick_reply();
                                cx.notify();
                            }))
                            .child("Send"),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let active_filter = self.state.layout.filter;
        let sections = self.state.sidebar_sections();
        let active_session_id = self.state.layout.active_session_id().map(str::to_owned);
        let pane_sessions = self.state.layout.pane_sessions.clone();
        let visible_panes = self.state.layout.visible_pane_count();

        let filter_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .children(SessionFilter::ALL.into_iter().map(|filter| {
                let selected = filter == active_filter;
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "filter-{}",
                        filter.label()
                    ))))
                    .flex_1()
                    .py_1()
                    .rounded_sm()
                    .text_center()
                    .text_xs()
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .bg(if selected {
                        rgb(COLOR_BG_CARD_ACTIVE)
                    } else {
                        rgb(COLOR_BG_SIDEBAR)
                    })
                    .text_color(if selected {
                        rgb(COLOR_ACCENT_SKY)
                    } else {
                        rgb(COLOR_TEXT_SECONDARY)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.state.layout.filter = filter;
                        view.save_layout();
                        cx.notify();
                    }))
                    .child(filter.label())
            }));

        let is_empty = sections.is_empty();
        let section_blocks: Vec<Div> = sections
            .into_iter()
            .map(|section| {
                let is_team = section.team_id.is_some();
                let header = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .pt_1()
                    .pb(px(2.0))
                    .child(
                        div().flex().flex_row().items_center().gap_1().child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_team {
                                    rgb(COLOR_TEXT_PRIMARY)
                                } else {
                                    rgb(COLOR_TEXT_SECONDARY)
                                })
                                .child(if is_team {
                                    format!("TEAM · {}", section.title)
                                } else {
                                    "SOLO SESSIONS".to_owned()
                                }),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .when(section.needs_you_count > 0, |row| {
                                row.child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgba(0xF59E0B22))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(COLOR_ACCENT_AMBER))
                                        .child(format!("! {}", section.needs_you_count)),
                                )
                            })
                            .child(div().text_xs().text_color(rgb(COLOR_TEXT_MUTED)).child(
                                format!("{}/{}", section.running_count, section.rows.len()),
                            )),
                    );

                let cards: Vec<Div> = section
                    .rows
                    .into_iter()
                    .filter_map(|row| {
                        let session = self.state.session_by_id(&row.session_id)?;
                        let is_active =
                            active_session_id.as_deref() == Some(row.session_id.as_str());
                        let bound_badge = (0..visible_panes).find_map(|idx| {
                            (pane_sessions[idx].as_deref() == Some(row.session_id.as_str()))
                                .then(|| pane_badge_label(idx))
                        });
                        Some(self.render_sidebar_member_row(
                            session,
                            &row,
                            is_active,
                            bound_badge,
                            cx,
                        ))
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(header)
                    .children(cards)
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.state.layout.sidebar_width))
            .h_full()
            .bg(rgb(COLOR_BG_SIDEBAR))
            .border_r_1()
            .border_color(rgb(COLOR_BORDER))
            .child(filter_row)
            .child(
                div()
                    .id("sidebar-session-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(is_empty, |list| {
                        list.child(
                            div()
                                .p_4()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .child("No matching sessions.\nPress ⌘N to launch a shell or coding agent, or ⌘H for History."),
                        )
                    })
                    .children(section_blocks),
            )
    }

    fn render_sidebar_member_row(
        &self,
        session: &SessionInfo,
        row: &SidebarMemberRow,
        is_active: bool,
        bound_badge: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let indent_px = (row.depth.min(3) as f32) * 14.0;
        let card = self.render_session_card(session, row.is_lead, is_active, bound_badge, cx);

        if row.depth == 0 {
            div().flex().flex_col().child(card)
        } else {
            div()
                .flex()
                .flex_row()
                .items_stretch()
                .pl(px(indent_px))
                .child(
                    div()
                        .flex_none()
                        .w(px(2.0))
                        .mr_1()
                        .my_1()
                        .rounded_full()
                        .bg(rgb(COLOR_BORDER)),
                )
                .child(div().flex_1().min_w(px(0.0)).child(card))
        }
    }

    fn render_session_card(
        &self,
        session: &SessionInfo,
        is_lead: bool,
        is_active: bool,
        bound_badge: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = session.id.as_str().to_owned();
        let click_id = id.clone();
        let action_id = id.clone();
        let exited = session.process.is_exited();
        let (state_label, state_color) = session_state_badge(session);
        let agent = self.state.agent_visual_for(session);
        let title = session
            .name
            .clone()
            .unwrap_or_else(|| short_session_id(&id));
        let cmd_preview = if session.command.is_empty() {
            "$SHELL".to_owned()
        } else {
            session.command.join(" ")
        };
        let message = session
            .status
            .attention
            .as_ref()
            .and_then(|a| a.reason.clone())
            .or_else(|| session.status.message.clone())
            .unwrap_or_default();

        div()
            .id(ElementId::Name(SharedString::from(format!("card-{id}"))))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(if is_active {
                rgb(COLOR_ACCENT_SKY)
            } else if !exited && session.status.state == AgentState::Blocked {
                rgba(0xF59E0B77)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .bg(if is_active {
                rgb(COLOR_BG_CARD_ACTIVE)
            } else {
                rgb(COLOR_BG_ELEVATED)
            })
            .cursor_pointer()
            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.state.clear_text_focus();
                let focused = view.state.layout.focused_pane;
                view.assign_and_attach(focused, click_id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(7.0))
                                    .h(px(7.0))
                                    .rounded_full()
                                    .bg(rgb(state_color)),
                            )
                            .child(render_agent_badge(&agent))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_none()
                            .when(is_lead, |row| row.child(render_lead_badge()))
                            .when_some(bound_badge, |row, badge| {
                                row.child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgba(0x38BDF824))
                                        .text_xs()
                                        .text_color(rgb(COLOR_ACCENT_SKY))
                                        .child(badge),
                                )
                            }),
                    ),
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
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(state_color))
                            .child(state_label),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "card-act-{id}"
                            ))))
                            .px_2()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
                            .bg(rgb(COLOR_BG_INPUT))
                            .text_xs()
                            .text_color(if exited {
                                rgb(COLOR_TEXT_SECONDARY)
                            } else {
                                rgb(COLOR_ACCENT_RED)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_click(cx.listener(move |view, _, _window, cx| {
                                cx.stop_propagation();
                                if exited {
                                    view.backend.send(BackendCommand::Remove {
                                        target: action_id.clone(),
                                        force: false,
                                    });
                                } else {
                                    view.backend.send(BackendCommand::Kill {
                                        target: action_id.clone(),
                                    });
                                }
                                cx.notify();
                            }))
                            .child(if exited { "Rm" } else { "Kill" }),
                    ),
            )
            .when(!message.is_empty(), |card| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(message),
                )
            })
            .child(
                self.apply_mono_font(div())
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(cmd_preview),
            )
    }

    fn render_terminal_pane(&self, pane: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let is_focused = self.state.layout.focused_pane == pane
            && !self.state.quick_reply_focused
            && !self.state.banner_reply_focused
            && !self.state.new_session.open
            && !self.state.history.open;
        let bound_id = self.state.layout.pane_sessions[pane].as_deref();
        let session = bound_id.and_then(|id| self.state.session_by_id(id));
        let is_attached = bound_id.is_some() && self.attached_sessions[pane].as_deref() == bound_id;

        let header = match session {
            Some(s) => {
                let (state_label, state_color) = session_state_badge(s);
                let agent = self.state.agent_visual_for(s);
                let display_name = s
                    .name
                    .clone()
                    .unwrap_or_else(|| short_session_id(s.id.as_str()));
                let cmd_text = if s.command.is_empty() {
                    "$SHELL".to_owned()
                } else {
                    s.command.join(" ")
                };
                let team_label = s.meta.team_name.clone().or_else(|| s.meta.team_id.clone());
                let is_lead = s.meta.role == TeamRole::Lead;

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(34.0))
                    .px_3()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER))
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
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_focused {
                                        rgb(COLOR_ACCENT_SKY)
                                    } else {
                                        rgb(COLOR_TEXT_MUTED)
                                    })
                                    .child(format!("P{}", pane + 1)),
                            )
                            .child(render_agent_badge(&agent))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                                    .child(display_name),
                            )
                            .when(is_lead, |row| row.child(render_lead_badge()))
                            .when_some(team_label, |row, team| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgb(COLOR_BG_INPUT))
                                        .border_1()
                                        .border_color(rgb(COLOR_BORDER))
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child(team),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .px_2()
                                    .rounded_full()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(rgb(state_color))
                                    .text_xs()
                                    .text_color(rgb(state_color))
                                    .child(state_label),
                            )
                            .child(
                                self.apply_mono_font(div())
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(cmd_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_none()
                            .when(self.has_non_empty_selection(pane), |row| {
                                row.child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "pane-copy-btn-{pane}"
                                        ))))
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_full()
                                        .bg(rgba(0x38BDF824))
                                        .border_1()
                                        .border_color(rgba(0x38BDF877))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(COLOR_ACCENT_SKY))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgba(0x38BDF838)))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.state.layout.focus_pane(pane);
                                            if view.copy_pane_selection(pane, cx) {
                                                cx.notify();
                                            }
                                        }))
                                        .child("Copy ⌘C"),
                                )
                            })
                            .when(!self.follow_tail[pane], |row| {
                                row.child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "pane-bottom-btn-{pane}"
                                        ))))
                                        .px_2()
                                        .py(px(1.0))
                                        .rounded_full()
                                        .bg(rgba(0x38BDF81F))
                                        .border_1()
                                        .border_color(rgba(0x38BDF866))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(COLOR_ACCENT_SKY))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgba(0x38BDF833)))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.focus_handle.focus(window, cx);
                                            view.state.layout.focus_pane(pane);
                                            view.snap_pane_to_bottom(pane);
                                            cx.notify();
                                        }))
                                        .child("↓ Bottom"),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if is_attached {
                                        rgb(COLOR_ACCENT_EMERALD)
                                    } else {
                                        rgb(COLOR_TEXT_MUTED)
                                    })
                                    .child(if is_attached { "● LIVE" } else { "○ IDLE" }),
                            ),
                    )
            }
            None => div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(34.0))
                .px_3()
                .bg(rgb(COLOR_BG_ELEVATED))
                .border_b_1()
                .border_color(rgb(COLOR_BORDER))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(COLOR_TEXT_MUTED))
                        .child(format!("Pane {} — Unassigned", pane + 1)),
                ),
        };

        let body = if session.is_some() {
            let rendered = self.panes[pane].rendered_lines();
            let wants_pty_wheel = self.panes[pane].wants_pty_wheel();
            let selection_range = self.selections[pane]
                .filter(|sel| !sel.is_empty())
                .map(|sel| sel.normalized(&rendered));
            let line_h = px(TERMINAL_LINE_HEIGHT_PX);
            self.apply_mono_font(div())
                .id(ElementId::Name(SharedString::from(format!(
                    "term-scroll-{pane}"
                ))))
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .cursor_text()
                .when(wants_pty_wheel, |el| el.overflow_hidden())
                .when(!wants_pty_wheel, |el| el.overflow_y_scroll())
                .track_scroll(&self.scroll_handles[pane])
                .on_scroll(cx.listener(move |view, event: &ScrollEvent, _window, cx| {
                    view.handle_terminal_scroll(pane, event, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        view.handle_terminal_mouse_down(pane, event, window, cx);
                    }),
                )
                .p(px(TERMINAL_PADDING_PX))
                .bg(rgb(COLOR_BG_BASE))
                .text_size(px(TERMINAL_FONT_PX))
                .line_height(line_h)
                .flex()
                .flex_col()
                .child(
                    div().flex().flex_col().w_full().flex_shrink_0().children(
                        rendered
                            .into_iter()
                            .enumerate()
                            .map(move |(line_idx, line)| {
                                let line = apply_selection_to_line(
                                    &line,
                                    line_idx,
                                    selection_range,
                                    SELECTION_BG_RGB,
                                );
                                if line.runs.is_empty() {
                                    div().h(line_h).flex_shrink_0().child(" ")
                                } else {
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_shrink_0()
                                        .h(line_h)
                                        .whitespace_nowrap()
                                        .children(line.runs.into_iter().map(|run| {
                                            let mut span = div()
                                                .text_color(rgb(run.fg))
                                                .whitespace_nowrap()
                                                .child(run.text);
                                            if let Some(bg) = run.bg {
                                                span = span.bg(rgb(bg));
                                            }
                                            if run.bold {
                                                span = span.font_weight(FontWeight::BOLD);
                                            }
                                            if run.dim {
                                                span = span.opacity(0.65);
                                            }
                                            span
                                        }))
                                }
                            }),
                    ),
                )
        } else {
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "term-empty-{pane}"
                ))))
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(rgb(COLOR_BG_BASE))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                        .child("No Session Attached"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_MUTED))
                        .child("Click a session in the Team Sidebar or press ⌘N to spawn one."),
                )
        };

        let view = cx.entity();
        div()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(body) = bounds.get(1).copied() else {
                    return;
                };
                let width = body.size.width.as_f32();
                let height = body.size.height.as_f32();
                let view = view.clone();
                window.defer(cx, move |_window, cx| {
                    view.update(cx, |this, cx| {
                        if this.apply_measured_size(pane, width, height) {
                            cx.notify();
                        }
                    });
                });
            })
            .id(ElementId::Name(SharedString::from(format!("pane-{pane}"))))
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .border_1()
            .border_color(if is_focused {
                rgb(COLOR_ACCENT_SKY)
            } else {
                rgb(COLOR_BORDER)
            })
            .rounded_md()
            .overflow_hidden()
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.state.clear_text_focus();
                view.state.layout.focus_pane(pane);
                view.save_layout();
                view.request_inspector_refresh(false);
                cx.notify();
            }))
            .child(header)
            .child(body)
    }

    fn render_workspace_panes(&self, cx: &mut Context<Self>) -> Div {
        match self.state.layout.pane_mode {
            PaneMode::Single => div()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .p_2()
                .flex()
                .flex_row()
                .child(self.render_terminal_pane(0, cx)),
            PaneMode::Split => div()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .p_2()
                .flex()
                .flex_row()
                .gap_2()
                .child(self.render_terminal_pane(0, cx))
                .child(self.render_terminal_pane(1, cx)),
            PaneMode::Grid => div()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(self.render_terminal_pane(0, cx))
                        .child(self.render_terminal_pane(1, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(self.render_terminal_pane(2, cx))
                        .child(self.render_terminal_pane(3, cx)),
                ),
        }
    }

    fn render_inspector_panel(&self, cx: &mut Context<Self>) -> Div {
        let vm = self.state.inspector_view_model();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(INSPECTOR_WIDTH))
            .h_full()
            .bg(rgb(COLOR_BG_SIDEBAR))
            .border_l_1()
            .border_color(rgb(COLOR_BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(34.0))
                    .px_3()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child("AGENT INSPECTOR"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("inspector-refresh-btn")
                                    .px_2()
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        view.request_inspector_refresh(true);
                                        cx.notify();
                                    }))
                                    .child("↻"),
                            )
                            .child(
                                div()
                                    .id("inspector-close-btn")
                                    .px_2()
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        view.toggle_inspector();
                                        cx.notify();
                                    }))
                                    .child("✕"),
                            ),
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
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("Select a session to inspect identity, session hash, resume command, git status, and timeline."),
                    }),
            )
    }

    fn render_inspector_body(&self, vm: InspectorViewModel, cx: &mut Context<Self>) -> Div {
        let copy_cmd = vm.resume_command.clone();
        let revive_id = vm.session_id.clone();
        let kill_id = vm.session_id.clone();
        let promote_team_id = vm.team_id.clone();
        let promote_target = vm.session_id.clone();
        let running = vm.process_running;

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
                    COLOR_ACCENT_EMERALD
                } else {
                    COLOR_ACCENT_AMBER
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
                                    .text_color(rgb(COLOR_ACCENT_SKY))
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
                                .bg(rgb(COLOR_BG_INPUT))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                .child(preview_lines.join("\n")),
                        )
                    })
            }
            None => div()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_MUTED))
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
                    .bg(rgb(COLOR_BG_INPUT))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child(entry.label.clone()),
                    )
                    .when_some(entry.detail.clone(), |row, detail| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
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
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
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
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(COLOR_TEXT_PRIMARY))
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
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child(format!("{} · {}", vm.agent.display_name, role_label))
                            .child(
                                self.apply_mono_font(div())
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child(short_session_id(&vm.session_id)),
                            ),
                    )
                    .when_some(vm.team_name.clone().or(vm.team_id.clone()), |card, team| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_SKY))
                                .child(format!("Team: {team}")),
                        )
                    })
                    .when_some(vm.task_summary.clone(), |card, summary| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_SECONDARY))
                                .child(summary),
                        )
                    }),
            )
            // Session Hash & Native Resume Command.
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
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
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .child("SESSION HASH & RESUME"),
                            )
                            .child(
                                div()
                                    .id("inspector-copy-resume-btn")
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(rgba(0x38BDF824))
                                    .border_1()
                                    .border_color(rgb(COLOR_ACCENT_SKY))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_ACCENT_SKY))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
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
                        self.apply_mono_font(div())
                            .text_xs()
                            .text_color(if vm.agent_session_hash.is_some() {
                                rgb(COLOR_ACCENT_EMERALD)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .child(
                                vm.agent_session_hash.clone().unwrap_or_else(|| {
                                    "No vendor session hash bound yet".to_owned()
                                }),
                            ),
                    )
                    .child(
                        self.apply_mono_font(div())
                            .p_2()
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child(vm.resume_command.clone()),
                    ),
            )
            // Workspace & Git summary.
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child("WORKSPACE & GIT"),
                    )
                    .child(
                        self.apply_mono_font(div())
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .child(vm.cwd.clone()),
                    )
                    .when_some(vm.worktree_path.clone(), |sec, wt| {
                        sec.child(
                            self.apply_mono_font(div())
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_AMBER))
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
                            .border_color(rgb(COLOR_ACCENT_EMERALD))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_ACCENT_EMERALD))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(move |view, _, _window, cx| {
                                view.backend.send(BackendCommand::ReviveSession {
                                    session_id: revive_id.clone(),
                                });
                                cx.notify();
                            }))
                            .child("Revive"),
                    )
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
                                .border_color(rgb(COLOR_ACCENT_GOLD))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(COLOR_ACCENT_GOLD))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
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
                            .border_color(rgb(COLOR_ACCENT_RED))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_ACCENT_RED))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(move |view, _, _window, cx| {
                                if running {
                                    view.backend.send(BackendCommand::Kill {
                                        target: kill_id.clone(),
                                    });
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
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .child(format!("STATUS TIMELINE ({})", vm.timeline.len())),
                    )
                    .when(timeline_rows.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .child("No persisted audit events yet."),
                        )
                    })
                    .children(timeline_rows),
            )
    }

    fn render_history_drawer(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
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
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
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
                                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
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
                                                        .bg(rgb(COLOR_BG_ELEVATED))
                                                        .border_1()
                                                        .border_color(rgb(COLOR_BORDER))
                                                        .text_xs()
                                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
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
                                                        .text_color(rgb(COLOR_ACCENT_EMERALD))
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
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child(rec.cwd.clone())
                                            .when_some(hash_preview, |row, hp| {
                                                row.child(
                                                    div()
                                                        .text_color(rgb(COLOR_ACCENT_EMERALD))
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
                                    .border_color(rgb(COLOR_ACCENT_EMERALD))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_ACCENT_EMERALD))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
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
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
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
                                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                                                    .child(team.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rgb(COLOR_BG_ELEVATED))
                                                    .border_1()
                                                    .border_color(rgb(COLOR_BORDER))
                                                    .text_xs()
                                                    .text_color(rgb(COLOR_ACCENT_SKY))
                                                    .child(format!("{member_count} members")),
                                            ),
                                    )
                                    .child(
                                        self.apply_mono_font(div())
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child(team.cwd.clone()),
                                    )
                                    .when_some(team.notes.clone(), |col, notes| {
                                        col.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(COLOR_TEXT_SECONDARY))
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
                                    .bg(rgba(0x38BDF824))
                                    .border_1()
                                    .border_color(rgb(COLOR_ACCENT_SKY))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_ACCENT_SKY))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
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
            .bg(rgba(0x05080ECC))
            .flex()
            .flex_row()
            .justify_end()
            .on_click(cx.listener(|view, _, _window, cx| {
                view.state.history.close();
                cx.notify();
            }))
            .child(
                div()
                    .id("history-drawer-panel")
                    .w(px(620.0))
                    .h_full()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_l_1()
                    .border_color(rgb(COLOR_BORDER))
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
                            .border_color(rgb(COLOR_BORDER))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                                            .child("Agent History & Team Revive"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child("Tab switch · Type to filter · Esc close"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("history-refresh-btn")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_BG_INPUT))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER))
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|view, _, _window, cx| {
                                                cx.stop_propagation();
                                                view.state.history.loading = true;
                                                view.backend.send(BackendCommand::RefreshHistory);
                                                cx.notify();
                                            }))
                                            .child("Refresh"),
                                    )
                                    .child(
                                        div()
                                            .id("history-close-btn")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_BG_INPUT))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER))
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|view, _, _window, cx| {
                                                cx.stop_propagation();
                                                view.state.history.close();
                                                cx.notify();
                                            }))
                                            .child("Close"),
                                    ),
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
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .child(div().flex().flex_row().items_center().gap_2().children(
                                HistoryTab::ALL.into_iter().map(|tab| {
                                    let selected = tab == active_tab;
                                    let count = match tab {
                                        HistoryTab::Sessions => drawer.sessions.len(),
                                        HistoryTab::Teams => drawer.teams.len(),
                                    };
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "hist-tab-{}",
                                            tab.label()
                                        ))))
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(if selected {
                                            rgb(COLOR_ACCENT_SKY)
                                        } else {
                                            rgb(COLOR_BORDER)
                                        })
                                        .bg(if selected {
                                            rgb(COLOR_BG_CARD_ACTIVE)
                                        } else {
                                            rgb(COLOR_BG_INPUT)
                                        })
                                        .text_xs()
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if selected {
                                            rgb(COLOR_ACCENT_SKY)
                                        } else {
                                            rgb(COLOR_TEXT_SECONDARY)
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |view, _, _window, cx| {
                                            cx.stop_propagation();
                                            view.state.history.tab = tab;
                                            cx.notify();
                                        }))
                                        .child(format!("{} ({count})", tab.label()))
                                }),
                            ))
                            .child(
                                self.apply_mono_font(div())
                                    .id("history-search-input")
                                    .h(px(32.0))
                                    .px_3()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(if drawer.search_focused {
                                        rgb(COLOR_ACCENT_SKY)
                                    } else {
                                        rgb(COLOR_BORDER)
                                    })
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(if drawer.query.is_empty() {
                                        rgb(COLOR_TEXT_MUTED)
                                    } else {
                                        rgb(COLOR_TEXT_PRIMARY)
                                    })
                                    .cursor_text()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.state.history.search_focused = true;
                                        cx.notify();
                                    }))
                                    .child(query_display),
                            ),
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
                                        .text_color(rgb(COLOR_TEXT_MUTED))
                                        .child("Loading persisted history..."),
                                )
                            })
                            .when(!drawer.loading && is_empty, |list| {
                                list.child(
                                    div()
                                        .p_4()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(COLOR_BORDER_SUBTLE))
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_MUTED))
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
                                .border_color(rgb(COLOR_BORDER))
                                .bg(rgb(COLOR_BG_SIDEBAR))
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_EMERALD))
                                .child(banner),
                        )
                    }),
            )
    }

    fn render_quick_reply_bar(&self, cx: &mut Context<Self>) -> Div {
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
            .bg(rgb(COLOR_BG_ELEVATED))
            .border_t_1()
            .border_color(rgb(COLOR_BORDER))
            .child(
                self.apply_mono_font(div())
                    .id("quick-reply-input")
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(28.0))
                    .px_3()
                    .rounded_md()
                    .bg(rgb(COLOR_BG_INPUT))
                    .border_1()
                    .border_color(if focused {
                        rgb(COLOR_ACCENT_SKY)
                    } else {
                        rgb(COLOR_BORDER)
                    })
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(if has_text {
                        rgb(COLOR_TEXT_PRIMARY)
                    } else {
                        rgb(COLOR_TEXT_MUTED)
                    })
                    .cursor_text()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.state.clear_text_focus();
                        view.state.quick_reply_focused = true;
                        cx.notify();
                    }))
                    .child(display),
            )
            .child(
                div()
                    .id("quick-reply-send-btn")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(if has_text {
                        rgb(COLOR_ACCENT_SKY)
                    } else {
                        rgb(COLOR_BG_INPUT)
                    })
                    .border_1()
                    .border_color(if has_text {
                        rgb(COLOR_ACCENT_SKY)
                    } else {
                        rgb(COLOR_BORDER)
                    })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if has_text {
                        rgb(COLOR_BG_BASE)
                    } else {
                        rgb(COLOR_TEXT_MUTED)
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.submit_quick_reply();
                        cx.notify();
                    }))
                    .child("Send"),
            )
            .when_some(self.state.status_banner.clone(), |bar, banner| {
                bar.child(
                    div()
                        .max_w(px(280.0))
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(banner),
                )
            })
    }

    fn render_new_session_modal(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let draft = &self.state.new_session;
        let name_focused = !draft.focus_command;
        let cmd_focused = draft.focus_command;

        let name_display = if draft.name.is_empty() {
            if name_focused {
                "▏ Optional name (e.g. reviewer)".to_owned()
            } else {
                "Optional name (e.g. reviewer)".to_owned()
            }
        } else if name_focused {
            format!("{}▏", draft.name)
        } else {
            draft.name.clone()
        };

        let cmd_display = if draft.command.is_empty() {
            if cmd_focused {
                "▏ Command (blank defaults to $SHELL)".to_owned()
            } else {
                "Command (blank defaults to $SHELL)".to_owned()
            }
        } else if cmd_focused {
            format!("{}▏", draft.command)
        } else {
            draft.command.clone()
        };

        div()
            .id("new-session-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x05080ECC))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|view, _, _window, cx| {
                view.state.new_session.close();
                cx.notify();
            }))
            .child(
                div()
                    .id("new-session-dialog")
                    .w(px(460.0))
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(COLOR_BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                                    .child("New Session"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child("Tab switch · Enter spawn · Esc close"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .child("Session Name (optional)"),
                            )
                            .child(
                                self.apply_mono_font(div())
                                    .id("modal-name-input")
                                    .h(px(34.0))
                                    .px_3()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(if name_focused {
                                        rgb(COLOR_ACCENT_SKY)
                                    } else {
                                        rgb(COLOR_BORDER)
                                    })
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(if draft.name.is_empty() {
                                        rgb(COLOR_TEXT_MUTED)
                                    } else {
                                        rgb(COLOR_TEXT_PRIMARY)
                                    })
                                    .cursor_text()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.state.new_session.focus_command = false;
                                        cx.notify();
                                    }))
                                    .child(name_display),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .child("Command"),
                            )
                            .child(
                                self.apply_mono_font(div())
                                    .id("modal-cmd-input")
                                    .h(px(34.0))
                                    .px_3()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(if cmd_focused {
                                        rgb(COLOR_ACCENT_SKY)
                                    } else {
                                        rgb(COLOR_BORDER)
                                    })
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(if draft.command.is_empty() {
                                        rgb(COLOR_TEXT_MUTED)
                                    } else {
                                        rgb(COLOR_TEXT_PRIMARY)
                                    })
                                    .cursor_text()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.state.new_session.focus_command = true;
                                        cx.notify();
                                    }))
                                    .child(cmd_display),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("modal-cancel-btn")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_SECONDARY))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.state.new_session.close();
                                        cx.notify();
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("modal-spawn-btn")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(COLOR_ACCENT_SKY))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_BG_BASE))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.submit_new_session();
                                        cx.notify();
                                    }))
                                    .child("Spawn Session"),
                            ),
                    ),
            )
    }
}

impl Focusable for WellsAppView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WellsAppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let needs_you_queue = self.state.needs_you_queue();
        let active_needs_you = if needs_you_queue.is_empty() {
            None
        } else {
            let idx = self
                .state
                .banner_selected_index
                .min(needs_you_queue.len() - 1);
            Some((needs_you_queue[idx].clone(), needs_you_queue.len()))
        };
        let inspector_open = self.state.layout.inspector_open;

        div()
            .id("wells-app-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(COLOR_BG_BASE))
            .text_color(rgb(COLOR_TEXT_PRIMARY))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(Self::handle_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_root_mouse_up))
            .child(self.render_toolbar(cx))
            .child(self.render_team_tabs_bar(cx))
            .when_some(active_needs_you, |root, (item, total)| {
                root.child(self.render_needs_you_banner(item, total, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .flex()
                            .flex_col()
                            .child(self.render_workspace_panes(cx))
                            .child(self.render_quick_reply_bar(cx)),
                    )
                    .when(inspector_open, |row| {
                        row.child(self.render_inspector_panel(cx))
                    }),
            )
            .when(self.state.history.open, |root| {
                root.child(self.render_history_drawer(cx))
            })
            .when(self.state.new_session.open, |root| {
                root.child(self.render_new_session_modal(cx))
            })
    }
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

fn pane_badge_label(idx: usize) -> &'static str {
    match idx {
        0 => "P1",
        1 => "P2",
        2 => "P3",
        _ => "P4",
    }
}

fn status_counter_pill(label: String, fg: u32, bg: gpui::Rgba) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_full()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .child(label)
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

/// Returns `true` when GPUI's scroll container is positioned at the bottom.
///
/// In GPUI 0.3.0, `ScrollHandle::offset().y` is `<= 0.0` (`0.0` at the top, `-max_y` at the
/// bottom) while `ScrollHandle::max_offset().y` is `>= 0.0`.
pub(crate) fn is_scrolled_to_bottom(offset_y: f32, max_y: f32) -> bool {
    max_y <= 0.5 || offset_y <= -max_y + 4.0
}

#[cfg(test)]
mod tests {
    use super::is_scrolled_to_bottom;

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
}

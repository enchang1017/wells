//! Native macOS GPUI desktop view (`WellsAppView`) for `wells-app`.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Div, ElementId, FocusHandle, Focusable, FontWeight, KeyDownEvent, ScrollHandle,
    SharedString, Task, Window, div, prelude::*, px, rgb, rgba,
};
use wells_core::RuntimePaths;
use wells_protocol::{AgentState, DEFAULT_COLS, DEFAULT_ROWS, DaemonEvent, SessionId, SessionInfo};

use crate::backend::{AppBackend, BackendCommand, BackendEvent};
use crate::layout::{SessionFilter, WorkspaceLayout};
use crate::state::{AppState, note_live_pane};
use crate::terminal::{
    DEFAULT_BG_RGB, DEFAULT_FG_RGB, TERMINAL_FONT_PX, TERMINAL_LINE_HEIGHT_PX, TERMINAL_PADDING_PX,
    TerminalGrid, encode_keystroke, encode_paste, fit_terminal_cells,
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

const COLOR_TEXT_PRIMARY: u32 = DEFAULT_FG_RGB; // #E6EDF3
const COLOR_TEXT_SECONDARY: u32 = 0x8B949E;
const COLOR_TEXT_MUTED: u32 = 0x6E7681;

/// Polling cadence for draining [`AppBackend`] updates into GPUI (120 FPS responsive batching).
const BACKEND_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Root GPUI desktop view connecting the Attention Inbox sidebar, split terminal panes,
/// quick-reply bar, and `+ New Session` modal to [`AppBackend`].
pub struct WellsAppView {
    state: AppState,
    backend: AppBackend,
    layout_path: Option<PathBuf>,
    persist_layout: bool,
    panes: [TerminalGrid; 2],
    attached_sessions: [Option<String>; 2],
    pending_attach: [Option<String>; 2],
    measured: [(u16, u16); 2],
    scroll_handles: [ScrollHandle; 2],
    follow_tail: [bool; 2],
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
            panes: [TerminalGrid::default(), TerminalGrid::default()],
            attached_sessions: [None, None],
            pending_attach: [None, None],
            measured: [(DEFAULT_COLS, DEFAULT_ROWS), (DEFAULT_COLS, DEFAULT_ROWS)],
            scroll_handles: [ScrollHandle::new(), ScrollHandle::new()],
            follow_tail: [true, true],
            focus_handle,
            _poll_task: poll_task,
        }
    }

    fn save_layout(&self) {
        if !self.persist_layout {
            return;
        }
        if let Some(path) = &self.layout_path {
            let _ = self.state.layout.save_to_path(path);
        }
    }

    fn assign_and_attach(&mut self, pane: usize, session_id: String) {
        if pane >= 2 {
            return;
        }
        let already_live = self.attached_sessions[pane].as_deref() == Some(session_id.as_str())
            && self.state.layout.pane_sessions[pane].as_deref() == Some(session_id.as_str());
        self.state.layout.assign_session_to_pane(pane, &session_id);
        self.save_layout();
        if already_live {
            return;
        }
        self.pending_attach[pane] = Some(session_id.clone());
        self.backend.send(BackendCommand::AttachPane {
            pane,
            target: session_id,
        });
    }

    fn sync_pane_attachments(&mut self) {
        // Auto-select the highest-priority session into pane 0 if nothing is bound yet.
        if self.state.layout.pane_sessions[0].is_none()
            && let Some(first) = self.state.sessions.first()
        {
            self.state.layout.pane_sessions[0] = Some(first.id.as_str().to_owned());
        }

        let visible = self.state.layout.visible_pane_count();
        for pane in 0..2 {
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
                        self.attached_sessions = [None, None];
                        self.pending_attach = [None, None];
                    }
                }
                BackendEvent::SessionsReplaced(sessions) => {
                    let cleared = self.state.apply_sessions(sessions);
                    for pane in cleared {
                        self.panes[pane].reset();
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
                    let cleared = self.state.apply_event(&daemon_event);
                    for pane in cleared {
                        self.panes[pane].reset();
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
                }
                BackendEvent::PaneSnapshot {
                    pane,
                    session_id,
                    bytes,
                } => {
                    self.accept_snapshot(pane, &session_id, &bytes);
                }
                BackendEvent::PaneOutput {
                    pane,
                    session_id,
                    bytes,
                } => {
                    if pane < 2
                        && self.attached_sessions[pane].as_deref() == Some(session_id.as_str())
                        && self.state.layout.pane_sessions[pane].as_deref()
                            == Some(session_id.as_str())
                    {
                        self.panes[pane].feed(&bytes);
                        self.follow_output(pane);
                    }
                }
                BackendEvent::PaneDetached { pane, session_id } => {
                    if pane < 2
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
                    if pane < 2 {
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

    fn toggle_split(&mut self) {
        self.state.layout.toggle_split();
        if self.state.layout.split
            && self.state.layout.pane_sessions[1].is_none()
            && let Some(other) = self
                .state
                .sessions
                .iter()
                .find(|s| Some(s.id.as_str()) != self.state.layout.pane_sessions[0].as_deref())
        {
            self.state.layout.pane_sessions[1] = Some(other.id.as_str().to_owned());
        }
        self.save_layout();
        self.sync_pane_attachments();
    }

    fn submit_new_session(&mut self) {
        let (name, command) = self.state.new_session.to_spawn_args();
        self.state.new_session.close();
        let pane = self.state.layout.focused_pane.min(1);
        let (cols, rows) = self.measured[pane];
        self.backend.send(BackendCommand::Spawn {
            name,
            command,
            cols,
            rows,
        });
    }

    fn accept_snapshot(&mut self, pane: usize, session_id: &SessionId, bytes: &[u8]) {
        if !note_live_pane(
            &mut self.attached_sessions,
            &self.state.layout.pane_sessions,
            pane,
            session_id.as_str(),
        ) {
            return;
        }
        self.pending_attach[pane] = None;
        self.panes[pane].reset();
        self.panes[pane].feed(bytes);
        self.follow_output(pane);
    }

    fn follow_output(&mut self, pane: usize) {
        if pane < 2 && self.follow_tail[pane] {
            self.scroll_handles[pane].scroll_to_bottom();
        }
    }

    fn apply_measured_size(&mut self, pane: usize, width_px: f32, height_px: f32) -> bool {
        if pane >= 2 {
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

    fn note_scroll_position(&mut self, pane: usize) {
        if pane >= 2 {
            return;
        }
        let offset_y = self.scroll_handles[pane].offset().y.as_f32();
        let max_y = self.scroll_handles[pane].max_offset().y.as_f32();
        self.follow_tail[pane] = (offset_y - max_y).abs() < 4.0;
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
        self.backend.send(BackendCommand::SendText { target, text });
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
                    self.state.quick_reply_focused = false;
                    self.state.new_session.open_fresh();
                    cx.notify();
                    return;
                }
                "d" => {
                    self.toggle_split();
                    cx.notify();
                    return;
                }
                "r" => {
                    self.backend.send(BackendCommand::Refresh);
                    self.state.status_banner = Some("Refreshing sessions...".to_owned());
                    cx.notify();
                    return;
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        if self.state.new_session.open {
                            let single_line = text.replace(['\r', '\n'], " ");
                            self.state.new_session.push_str(&single_line);
                        } else if self.state.quick_reply_focused {
                            let single_line = text.replace(['\r', '\n'], " ");
                            self.state.quick_reply.push_str(&single_line);
                        } else {
                            let pane = self.state.layout.focused_pane;
                            self.backend.send(BackendCommand::SendRawInput {
                                pane,
                                bytes: encode_paste(&text),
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

        // Forward raw terminal keystrokes to the focused attached pane.
        if let Some(bytes) = encode_keystroke(key, key_char, ctrl, alt, cmd) {
            let pane = self.state.layout.focused_pane;
            self.backend
                .send(BackendCommand::SendRawInput { pane, bytes });
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let counts = self.state.attention_counts();
        let connected = self.state.daemon_connected;
        let split_active = self.state.layout.split;

        div()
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
                        format!("! {} Blocked", counts.blocked),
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
                    .child(
                        div()
                            .id("toolbar-split-btn")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(if split_active {
                                rgb(COLOR_ACCENT_SKY)
                            } else {
                                rgb(COLOR_BORDER)
                            })
                            .bg(if split_active {
                                rgba(0x38BDF824)
                            } else {
                                rgb(COLOR_BG_INPUT)
                            })
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if split_active {
                                rgb(COLOR_ACCENT_SKY)
                            } else {
                                rgb(COLOR_TEXT_SECONDARY)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.toggle_split();
                                cx.notify();
                            }))
                            .child(if split_active {
                                "Split 2P  ⌘D"
                            } else {
                                "Split  ⌘D"
                            }),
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
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.state.quick_reply_focused = false;
                                view.state.new_session.open_fresh();
                                cx.notify();
                            }))
                            .child("+ New  ⌘N"),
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
                                "● Daemon Connected"
                            } else {
                                "○ Reconnecting"
                            }),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let active_filter = self.state.layout.filter;
        let filtered = self.state.filtered_sessions();
        let active_session_id = self.state.layout.active_session_id().map(str::to_owned);
        let pane_sessions = self.state.layout.pane_sessions.clone();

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

        let cards: Vec<gpui::Stateful<Div>> = filtered
            .into_iter()
            .map(|session| {
                let id = session.id.as_str().to_owned();
                let is_active = active_session_id.as_deref() == Some(id.as_str());
                let bound_badge = if pane_sessions[0].as_deref() == Some(id.as_str()) {
                    Some("P1")
                } else if self.state.layout.split
                    && pane_sessions[1].as_deref() == Some(id.as_str())
                {
                    Some("P2")
                } else {
                    None
                };
                self.render_session_card(session, is_active, bound_badge, cx)
            })
            .collect();

        let is_empty = cards.is_empty();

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
                    .gap_2()
                    .when(is_empty, |list| {
                        list.child(
                            div()
                                .p_4()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .child("No matching sessions.\nPress ⌘N to launch a shell or coding agent."),
                        )
                    })
                    .children(cards),
            )
    }

    fn render_session_card(
        &self,
        session: &SessionInfo,
        is_active: bool,
        bound_badge: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = session.id.as_str().to_owned();
        let click_id = id.clone();
        let action_id = id.clone();
        let exited = session.process.is_exited();
        let (state_label, state_color) = session_state_badge(session);
        let title = session
            .name
            .clone()
            .unwrap_or_else(|| short_session_id(&id));
        let cmd_preview = if session.command.is_empty() {
            "$SHELL".to_owned()
        } else {
            session.command.join(" ")
        };
        let message = session.status.message.clone().unwrap_or_default();
        let app_tag = session.status.app.clone();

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
                rgba(0xF59E0B55)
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
                view.state.quick_reply_focused = false;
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
                            .gap_2()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(rgb(state_color)),
                            )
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
                            })
                            .when_some(app_tag, |row, app| {
                                row.child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgb(COLOR_BG_INPUT))
                                        .border_1()
                                        .border_color(rgb(COLOR_BORDER))
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child(app),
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
                div()
                    .text_xs()
                    .font_family("Menlo")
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
            && !self.state.new_session.open;
        let bound_id = self.state.layout.pane_sessions[pane].as_deref();
        let session = bound_id.and_then(|id| self.state.session_by_id(id));
        let is_attached = bound_id.is_some() && self.attached_sessions[pane].as_deref() == bound_id;

        let header = match session {
            Some(s) => {
                let (state_label, state_color) = session_state_badge(s);
                let display_name = s
                    .name
                    .clone()
                    .unwrap_or_else(|| short_session_id(s.id.as_str()));
                let cmd_text = if s.command.is_empty() {
                    "$SHELL".to_owned()
                } else {
                    s.command.join(" ")
                };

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
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .rounded_full()
                                    .bg(rgb(COLOR_BG_INPUT))
                                    .border_1()
                                    .border_color(rgb(state_color))
                                    .text_xs()
                                    .text_color(rgb(state_color))
                                    .child(state_label),
                            )
                            .when_some(s.status.app.clone(), |row, app| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_SECONDARY))
                                        .child(format!("@{app}")),
                                )
                            })
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_family("Menlo")
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(cmd_text),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(if is_attached {
                                rgb(COLOR_ACCENT_EMERALD)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .child(if is_attached { "● LIVE" } else { "○ IDLE" }),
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
            let line_h = px(TERMINAL_LINE_HEIGHT_PX);
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "term-scroll-{pane}"
                ))))
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handles[pane])
                .on_scroll(cx.listener(move |view, _: &gpui::ScrollEvent, _, _| {
                    view.note_scroll_position(pane);
                }))
                .p(px(TERMINAL_PADDING_PX))
                .bg(rgb(COLOR_BG_BASE))
                .font_family("Menlo")
                .text_size(px(TERMINAL_FONT_PX))
                .line_height(line_h)
                .flex()
                .flex_col()
                .children(rendered.into_iter().map(move |line| {
                    if line.runs.is_empty() {
                        div().h(line_h).child(" ")
                    } else {
                        div()
                            .flex()
                            .flex_row()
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
                }))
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
                        .child("Click a session in the Attention Inbox or press ⌘N to spawn one."),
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
                view.state.quick_reply_focused = false;
                view.state.layout.focus_pane(pane);
                view.save_layout();
                cx.notify();
            }))
            .child(header)
            .child(body)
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
                div()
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
                    .font_family("Menlo")
                    .text_color(if has_text {
                        rgb(COLOR_TEXT_PRIMARY)
                    } else {
                        rgb(COLOR_TEXT_MUTED)
                    })
                    .cursor_text()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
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
                        .max_w(px(260.0))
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
                                div()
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
                                    .font_family("Menlo")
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
                                div()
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
                                    .font_family("Menlo")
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
        let visible_panes = self.state.layout.visible_pane_count();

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
            .child(self.render_toolbar(cx))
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
                            .child(
                                div()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .min_w(px(0.0))
                                    .p_2()
                                    .flex()
                                    .flex_row()
                                    .gap_2()
                                    .child(self.render_terminal_pane(0, cx))
                                    .when(visible_panes == 2, |area| {
                                        area.child(self.render_terminal_pane(1, cx))
                                    }),
                            )
                            .child(self.render_quick_reply_bar(cx)),
                    ),
            )
            .when(self.state.new_session.open, |root| {
                root.child(self.render_new_session_modal(cx))
            })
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

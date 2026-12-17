//! Non-intrusive Background Job Peek & Parking drawer (`F29`).
//!
//! Lets users preview unpaned/parked daemon sessions read-only, pin the preview across focus
//! changes, park active sessions out of panes without killing their OS processes, promote a
//! previewed job into a new tab or split pane, and jump directly from in-terminal session
//! addresses (`t1`, `local:t2`, `<machine>:t3`).

use gpui::{
    Context, Div, ElementId, FontWeight, MouseButton, ScrollEvent, SharedString, div, prelude::*,
    px, rgb, rgba,
};
use wells_protocol::AgentState;

use super::team_model::Destination;
use super::{
    COLOR_ACCENT_AMBER, COLOR_ACCENT_EMERALD, COLOR_ACCENT_RED, COLOR_ACCENT_SKY, COLOR_BG_BASE,
    COLOR_BG_CARD_ACTIVE, COLOR_BG_CARD_HOVER, COLOR_BG_ELEVATED, COLOR_BG_INPUT, COLOR_BORDER,
    COLOR_BORDER_SUBTLE, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY,
    INSPECTOR_WIDTH, WellsAppView, brand, with_hit_target,
};
use crate::backend::BackendCommand;
use crate::layout::{PaneId, SplitAxis};
use crate::peek::{
    AddressJumpOutcome, PEEK_READ_LINES, collect_background_jobs, resolve_address_target,
};
use crate::terminal::line_plain_text;

impl WellsAppView {
    /// Opens the non-intrusive read-only Peek panel for `session_id` without killing processes
    /// or stealing main terminal keyboard input.
    pub(super) fn open_peek_session(&mut self, session_id: String) {
        let Some(session) = self.state.session_by_id(&session_id) else {
            self.state.status_banner =
                Some(format!("Session `{session_id}` is no longer available"));
            return;
        };
        let label = session
            .address
            .clone()
            .or_else(|| session.name.clone())
            .unwrap_or_else(|| session_id.chars().take(8).collect());

        self.peek.open_session(session_id.clone());
        self.state.mark_session_read(&session_id);

        // If any mounted pane already holds rendered VT100 lines for this session, seed them
        // immediately so preview feels instant while awaiting a fresh daemon read.
        if let Some(pane_id) = self.state.layout.find_pane_by_session(&session_id)
            && let Some(rt) = self.panes.get(&pane_id)
        {
            let lines: Vec<String> = rt
                .grid
                .rendered_lines()
                .iter()
                .map(line_plain_text)
                .collect();
            if lines.iter().any(|l| !l.trim().is_empty()) {
                self.peek.seed_lines(&session_id, lines);
            }
        }

        if self.state.daemon_connected {
            self.backend.send(BackendCommand::ReadPeek {
                session_id,
                lines: PEEK_READ_LINES,
            });
        } else if self.peek.lines.is_empty() {
            self.peek.loading = false;
        }
        self.peek_scroll.scroll_to_bottom();
        self.state.status_banner = Some(format!("Peeking {label}"));
    }

    /// Toggles the Peek drawer: closes if open, otherwise opens the highest-priority background job.
    pub(super) fn toggle_peek(&mut self) {
        if self.peek.open {
            self.close_peek();
            return;
        }
        let jobs = collect_background_jobs(&self.state);
        if let Some(first) = jobs.first() {
            self.open_peek_session(first.session_id.clone());
        } else {
            self.state.status_banner = Some("No background jobs to peek".to_owned());
        }
    }

    /// Closes the Peek drawer WITHOUT emitting `Kill` and WITHOUT disturbing terminal focus.
    pub(super) fn close_peek(&mut self) {
        self.last_jumped_peek_session = None;
        if self.peek.open {
            self.peek.close();
        }
    }

    /// Toggles Pin on the Peek drawer so it stays open across outside clicks and focus changes.
    pub(super) fn toggle_peek_pin(&mut self) {
        if !self.peek.open {
            return;
        }
        let pinned = self.peek.toggle_pin();
        self.state.status_banner = Some(if pinned {
            "Pinned peek panel".to_owned()
        } else {
            "Unpinned peek panel".to_owned()
        });
    }

    /// Refreshes the currently open Peek preview from the daemon (read-only).
    pub(super) fn refresh_open_peek(&mut self) {
        if !self.peek.open || !self.state.daemon_connected {
            return;
        }
        if let Some(session_id) = self.peek.session_id.clone() {
            self.backend.send(BackendCommand::ReadPeek {
                session_id,
                lines: PEEK_READ_LINES,
            });
        }
    }

    /// Detaches panes emptied or removed during `park_session` WITHOUT ever sending `Kill`.
    fn detach_parked_panes(&mut self, detached: Vec<PaneId>) {
        let mut removed = Vec::new();
        for pane_id in detached {
            if self.state.layout.contains_pane(pane_id) {
                if let Some(rt) = self.panes.get_mut(&pane_id) {
                    rt.grid.reset();
                    rt.pending_attach = None;
                    rt.selection = None;
                }
                self.state.live_panes.remove(&pane_id);
                self.spawning_panes.remove(&pane_id);
                self.backend.send(BackendCommand::DetachPane { pane_id });
            } else {
                removed.push(pane_id);
            }
        }
        if !removed.is_empty() {
            self.cleanup_detached_panes(removed);
        }
    }

    /// Parks `session_id` out of active panes into the Background/Parked shelf WITHOUT killing
    /// its daemon OS process. If already unpaned and parked, toggles the explicit Parked tag off.
    pub(super) fn park_session(&mut self, session_id: String) {
        let is_mounted = self
            .state
            .layout
            .find_pane_by_session(&session_id)
            .is_some();
        let already_parked = self.state.layout.is_session_parked(&session_id);

        if is_mounted || !already_parked {
            let detached = self.state.layout.park_session(&session_id);
            self.detach_parked_panes(detached);
            self.save_layout();
            self.request_inspector_refresh(false);
            self.state.status_banner =
                Some("Parked session to background (process kept running)".to_owned());
        } else {
            self.state.layout.unpark_session(&session_id);
            self.save_layout();
            self.state.status_banner =
                Some("Unmarked parked session (still running in background)".to_owned());
        }
    }

    /// Parks the session mounted in the currently focused pane without terminating its process.
    pub(super) fn park_focused_session(&mut self) {
        let Some(session_id) = self.state.layout.active_session_id().map(str::to_owned) else {
            self.state.status_banner = Some("No active session in focused pane to park".to_owned());
            return;
        };
        self.park_session(session_id);
    }

    /// Promotes the currently peeked session into a new tab in the active Space and focuses it.
    pub(super) fn promote_peek_to_tab(&mut self) {
        let Some(session_id) = self.peek.session_id.clone() else {
            return;
        };
        let label = self
            .state
            .session_by_id(&session_id)
            .and_then(|s| s.name.clone().or_else(|| s.address.clone()))
            .unwrap_or_else(|| session_id.chars().take(8).collect());
        let (_tab_id, pane_id) = self.state.layout.promote_session_to_tab(&session_id);
        self.show_terminal();
        self.ensure_pane_runtimes();
        self.assign_and_attach(pane_id, session_id.clone());
        self.record_recent_destination(Destination::Terminal(session_id.clone()));
        self.transition_peek_after_promote(&session_id);
        self.state.status_banner = Some(format!("Promoted {label} to new tab"));
    }

    /// Promotes the currently peeked session into a new right split pane beside the focused pane
    /// without destroying the current pane.
    pub(super) fn promote_peek_to_split(&mut self) {
        let Some(session_id) = self.peek.session_id.clone() else {
            return;
        };
        let label = self
            .state
            .session_by_id(&session_id)
            .and_then(|s| s.name.clone().or_else(|| s.address.clone()))
            .unwrap_or_else(|| session_id.chars().take(8).collect());
        let new_pane = self
            .state
            .layout
            .promote_session_to_split(&session_id, SplitAxis::Horizontal);
        self.show_terminal();
        self.ensure_pane_runtimes();
        self.assign_and_attach(new_pane, session_id.clone());
        self.record_recent_destination(Destination::Terminal(session_id.clone()));
        self.transition_peek_after_promote(&session_id);
        self.state.status_banner = Some(format!("Promoted {label} to split pane"));
    }

    fn transition_peek_after_promote(&mut self, promoted_id: &str) {
        if !self.peek.pinned {
            self.peek.close();
            return;
        }
        let next_bg = collect_background_jobs(&self.state)
            .into_iter()
            .find(|job| job.session_id != promoted_id);
        if let Some(next) = next_bg {
            self.open_peek_session(next.session_id);
        } else {
            self.peek.close();
        }
    }

    /// Resolves a clicked in-terminal session address (`t1`, `local:t2`, `<machine>:t3`):
    /// focuses its pane if mounted, or opens the non-intrusive Peek panel if unpaned.
    pub(super) fn jump_to_session_address(&mut self, raw_address: &str) {
        match resolve_address_target(raw_address, &self.state.sessions, &self.state.layout) {
            AddressJumpOutcome::FocusPane {
                pane_id,
                session_id,
            } => {
                self.last_jumped_peek_session = None;
                self.peek.dismiss_if_unpinned();
                self.show_terminal();
                self.state.layout.focus_pane(pane_id);
                self.state.mark_session_read(&session_id);
                self.record_recent_destination(Destination::Terminal(session_id));
                self.save_layout();
                self.sync_pane_attachments();
                self.request_inspector_refresh(false);
                self.state.status_banner = Some(format!("Jumped to {raw_address}"));
            }
            AddressJumpOutcome::OpenPeek { session_id } => {
                self.open_peek_session(session_id);
                self.state.status_banner = Some(format!("Peeking {raw_address}"));
            }
            AddressJumpOutcome::NotFound { reason, .. } => {
                self.state.status_banner = Some(reason);
            }
        }
    }

    /// Renders the floating non-intrusive Peek drawer anchored in the workspace pane region.
    pub(super) fn render_peek_panel(
        &self,
        window_width: f32,
        window_height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.theme();
        let sidebar_w = if self.state.layout.sidebar_visible {
            252.0
        } else {
            0.0
        };
        let inspector_w = if self.state.layout.inspector_open {
            INSPECTOR_WIDTH
        } else {
            0.0
        };
        let avail_w = (window_width - sidebar_w - inspector_w - 28.0).max(260.0);
        let panel_w = avail_w.min(480.0);
        let avail_h = (window_height - 130.0).max(180.0);
        let panel_h = if window_height < 620.0 {
            avail_h.min(236.0)
        } else {
            avail_h.min(300.0)
        };

        let target_id = self.peek.session_id.clone().unwrap_or_default();
        let session = self.state.session_by_id(&target_id);
        let agent = session.map(|s| self.state.agent_visual_for(s));
        let title = session
            .and_then(|s| s.name.as_deref())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .or_else(|| session.and_then(|s| s.address.clone()))
            .unwrap_or_else(|| {
                if target_id.is_empty() {
                    "Background Job".to_owned()
                } else {
                    target_id.chars().take(8).collect()
                }
            });
        let address = session.and_then(|s| s.address.clone());
        let cwd = session.map(|s| s.cwd.clone()).unwrap_or_default();
        let running = session.is_some_and(|s| !s.process.is_exited());
        let status_label = match session {
            Some(s) if s.process.is_exited() => "Exited",
            Some(s) => match s.status.state {
                AgentState::Blocked => "Needs You",
                AgentState::Error => "Error",
                AgentState::Working => "Working",
                AgentState::Done => "Done",
                AgentState::Idle => "Idle",
            },
            None => "Unknown",
        };
        let status_color = match session {
            Some(s) if s.process.is_exited() => COLOR_TEXT_MUTED,
            Some(s) => match s.status.state {
                AgentState::Blocked => COLOR_ACCENT_AMBER,
                AgentState::Error => COLOR_ACCENT_RED,
                AgentState::Working => COLOR_ACCENT_SKY,
                AgentState::Done => COLOR_ACCENT_EMERALD,
                AgentState::Idle => COLOR_TEXT_SECONDARY,
            },
            None => COLOR_TEXT_MUTED,
        };

        let is_pinned = self.peek.pinned;
        let is_parked = self.state.layout.is_session_parked(&target_id);
        let is_mounted = self.state.layout.find_pane_by_session(&target_id).is_some();
        let bg_jobs = collect_background_jobs(&self.state);
        let park_sid = target_id.clone();

        let header = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py(px(6.0))
            .bg(rgb(palette.bg_surface))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when_some(agent, |row, vis| row.child(brand::icon(&vis.kind, 15.0)))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_shrink(1.0)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text_primary))
                            .child(title),
                    )
                    .when_some(address, |row, addr| {
                        row.child(
                            self.apply_mono_font(div())
                                .flex_none()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded_sm()
                                .bg(rgba(0x66D6FF22))
                                .border_1()
                                .border_color(rgba(0x66D6FF66))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(COLOR_ACCENT_SKY))
                                .child(addr),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .bg(rgb(palette.bg_input))
                            .text_xs()
                            .text_color(rgb(status_color))
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(rgb(status_color)),
                            )
                            .child(status_label),
                    )
                    .when(is_parked, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded_sm()
                                .bg(rgba(0xF59E0B22))
                                .border_1()
                                .border_color(rgba(0xF59E0B66))
                                .text_xs()
                                .text_color(rgb(COLOR_ACCENT_AMBER))
                                .child("Parked"),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(with_hit_target(
                        div()
                            .id("peek-pin")
                            .debug_selector(|| "peek-pin".to_owned())
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(rgb(if is_pinned {
                                COLOR_BG_CARD_ACTIVE
                            } else {
                                COLOR_BG_INPUT
                            }))
                            .border_1()
                            .border_color(rgb(if is_pinned {
                                COLOR_ACCENT_SKY
                            } else {
                                COLOR_BORDER
                            }))
                            .text_xs()
                            .font_weight(if is_pinned {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(rgb(if is_pinned {
                                COLOR_ACCENT_SKY
                            } else {
                                COLOR_TEXT_SECONDARY
                            }))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(COLOR_BG_CARD_HOVER)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.toggle_peek_pin();
                                cx.notify();
                            }))
                            .child(if is_pinned { "Pinned" } else { "Pin" }),
                        "peek-pin",
                    ))
                    .child(with_hit_target(
                        div()
                            .id("peek-close")
                            .debug_selector(|| "peek-close".to_owned())
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_SECONDARY))
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(rgb(COLOR_BG_CARD_HOVER))
                                    .text_color(rgb(COLOR_TEXT_PRIMARY))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.close_peek();
                                cx.notify();
                            }))
                            .child("×"),
                        "peek-close",
                    )),
            );

        // Compact CWD + job switcher strip.
        let subtitle_bar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py(px(4.0))
            .bg(rgb(palette.bg_elevated))
            .border_b_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .child(if cwd.is_empty() {
                        "Read-only preview".to_owned()
                    } else {
                        cwd
                    }),
            )
            .when(bg_jobs.len() > 1, |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .children(bg_jobs.iter().take(4).map(|job| {
                            let sid = job.session_id.clone();
                            let active = sid == target_id;
                            let chip_label = job
                                .address
                                .clone()
                                .unwrap_or_else(|| job.display_name.chars().take(10).collect());
                            let selector = format!("peek-job-{sid}");
                            with_hit_target(
                                div()
                                    .id(ElementId::Name(SharedString::from(selector.clone())))
                                    .debug_selector({
                                        let s = selector.clone();
                                        move || s.clone()
                                    })
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(rgb(if active {
                                        COLOR_BG_CARD_ACTIVE
                                    } else {
                                        COLOR_BG_INPUT
                                    }))
                                    .border_1()
                                    .border_color(rgb(if active {
                                        COLOR_ACCENT_SKY
                                    } else {
                                        COLOR_BORDER
                                    }))
                                    .text_xs()
                                    .text_color(rgb(if active {
                                        COLOR_ACCENT_SKY
                                    } else {
                                        COLOR_TEXT_SECONDARY
                                    }))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.focus_handle.focus(window, cx);
                                        view.open_peek_session(sid.clone());
                                        cx.notify();
                                    }))
                                    .child(chip_label),
                                selector,
                            )
                        })),
                )
            });

        // Read-only monospace output body.
        let output_body = with_hit_target(
            self.apply_mono_font(div())
                .id("peek-output")
                .debug_selector(|| "peek-output".to_owned())
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .px_3()
                .py_2()
                .bg(rgb(palette.bg_canvas))
                .overflow_y_scroll()
                .track_scroll(&self.peek_scroll)
                .flex()
                .flex_col()
                .gap(px(1.0))
                .text_xs()
                .text_color(rgb(palette.text_primary))
                .when_some(self.peek.error.clone(), |body, err| {
                    body.child(div().text_color(rgb(COLOR_ACCENT_RED)).child(err))
                })
                .when(self.peek.error.is_none() && self.peek.loading, |body| {
                    body.child(
                        div()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("Loading read-only preview..."),
                    )
                })
                .when(
                    self.peek.error.is_none() && !self.peek.loading && self.peek.lines.is_empty(),
                    |body| {
                        body.child(div().text_color(rgb(COLOR_TEXT_MUTED)).child(if running {
                            "No output captured yet (session running in background)."
                        } else {
                            "No output captured."
                        }))
                    },
                )
                .when(
                    self.peek.error.is_none() && !self.peek.lines.is_empty(),
                    |body| {
                        body.children(self.peek.lines.iter().map(|line| {
                            div().whitespace_nowrap().child(if line.is_empty() {
                                " ".to_owned()
                            } else {
                                line.clone()
                            })
                        }))
                    },
                ),
            "peek-output",
        );

        let park_label = if is_mounted {
            "Park"
        } else if is_parked {
            "Parked ✓"
        } else {
            "Park"
        };

        let footer = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py(px(6.0))
            .bg(rgb(palette.bg_surface))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(with_hit_target(
                div()
                    .id("peek-park")
                    .debug_selector(|| "peek-park".to_owned())
                    .px_2()
                    .py(px(3.0))
                    .rounded_sm()
                    .bg(rgb(if is_parked && !is_mounted {
                        COLOR_BG_CARD_ACTIVE
                    } else {
                        COLOR_BG_INPUT
                    }))
                    .border_1()
                    .border_color(rgb(if is_parked && !is_mounted {
                        COLOR_ACCENT_AMBER
                    } else {
                        COLOR_BORDER
                    }))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if is_parked && !is_mounted {
                        COLOR_ACCENT_AMBER
                    } else {
                        COLOR_TEXT_SECONDARY
                    }))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(rgb(COLOR_BG_CARD_HOVER))
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_handle.focus(window, cx);
                        if !park_sid.is_empty() {
                            view.park_session(park_sid.clone());
                        }
                        cx.notify();
                    }))
                    .child(park_label),
                "peek-park",
            ))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(with_hit_target(
                        div()
                            .id("peek-to-split")
                            .debug_selector(|| "peek-to-split".to_owned())
                            .px_2()
                            .py(px(3.0))
                            .rounded_sm()
                            .bg(rgb(COLOR_BG_INPUT))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(COLOR_TEXT_PRIMARY))
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(rgb(COLOR_BG_CARD_HOVER))
                                    .border_color(rgb(COLOR_ACCENT_SKY))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.promote_peek_to_split();
                                cx.notify();
                            }))
                            .child("To Split"),
                        "peek-to-split",
                    ))
                    .child(with_hit_target(
                        div()
                            .id("peek-to-tab")
                            .debug_selector(|| "peek-to-tab".to_owned())
                            .px_2()
                            .py(px(3.0))
                            .rounded_sm()
                            .bg(rgb(COLOR_ACCENT_SKY))
                            .border_1()
                            .border_color(rgb(COLOR_ACCENT_SKY))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_BG_BASE))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_handle.focus(window, cx);
                                view.promote_peek_to_tab();
                                cx.notify();
                            }))
                            .child("To Tab"),
                        "peek-to-tab",
                    )),
            );

        with_hit_target(
            div()
                .id("peek-panel")
                .debug_selector(|| "peek-panel".to_owned())
                .absolute()
                .bottom(px(8.0))
                .right(px(10.0))
                .w(px(panel_w))
                .h(px(panel_h))
                .flex()
                .flex_col()
                .rounded_lg()
                .overflow_hidden()
                .bg(rgb(COLOR_BG_ELEVATED))
                .border_1()
                .border_color(rgb(if is_pinned {
                    COLOR_ACCENT_SKY
                } else {
                    COLOR_BORDER
                }))
                .shadow_lg()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .child(header)
                .child(subtitle_bar)
                .child(output_body)
                .child(footer),
            "peek-panel",
        )
    }
}

//! Advanced tab management & pane zoom / swap / equalize actions and modals (`F28`, ADR-0013, ADR-0017).

use gpui::{Context, Div, FontWeight, KeyDownEvent, MouseButton, div, prelude::*, px, rgb};

use super::team_model::Destination;
use super::team_workspace::button;
use super::{WellsAppView, with_hit_target};
use crate::address::{AddressJumpOutcome, resolve_address_target};
use crate::layout::{MoveTabOutcome, NavDirection, SpaceId};

const KEYBOARD_SPLIT_RESIZE_STEP: f32 = 0.05;

#[derive(Default)]
pub(super) struct TabRenameModalState {
    pub(super) open: bool,
    pub(super) tab_id: u64,
    pub(super) title: String,
    pub(super) select_all: bool,
}

impl TabRenameModalState {
    pub(super) fn open_for(&mut self, tab_id: u64, current_title: Option<String>) {
        self.open = true;
        self.tab_id = tab_id;
        self.title = current_title.unwrap_or_default();
        self.select_all = !self.title.is_empty();
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.select_all = false;
    }

    pub(super) fn insert(&mut self, text: &str) {
        if std::mem::take(&mut self.select_all) {
            self.title.clear();
        }
        self.title.push_str(text);
    }

    fn backspace(&mut self) {
        if std::mem::take(&mut self.select_all) {
            self.title.clear();
        } else {
            self.title.pop();
        }
    }
}

impl WellsAppView {
    pub(super) fn open_rename_tab_modal(&mut self, tab_id: u64) {
        let current_title = self
            .state
            .layout
            .find_tab_by_id(tab_id)
            .and_then(|(s_idx, t_idx)| self.state.layout.spaces[s_idx].tabs[t_idx].title.clone());
        self.close_overlays();
        self.tab_rename_modal.open_for(tab_id, current_title);
    }

    pub(super) fn open_rename_active_tab_modal(&mut self) {
        let tab_id = self.state.layout.active_tab().id;
        self.open_rename_tab_modal(tab_id);
    }

    pub(super) fn submit_tab_rename_modal(&mut self) {
        let tab_id = self.tab_rename_modal.tab_id;
        let trimmed = self.tab_rename_modal.title.trim().to_owned();
        let new_title = (!trimmed.is_empty()).then_some(trimmed.clone());
        if self.state.layout.rename_tab(tab_id, new_title) {
            self.save_layout();
            self.state.status_banner = Some(if trimmed.is_empty() {
                "Reset tab title to automatic".to_owned()
            } else {
                format!("Renamed tab to {trimmed}")
            });
        }
        self.tab_rename_modal.close();
    }

    pub(super) fn handle_tab_rename_modal_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tab_rename_modal.open {
            return false;
        }
        cx.stop_propagation();
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let cmd = ks.modifiers.platform;
        let ctrl = ks.modifiers.control;

        match (key, cmd) {
            ("escape", _) | ("w", true) => self.tab_rename_modal.close(),
            ("enter" | "return", false) => self.submit_tab_rename_modal(),
            ("a", true) => self.tab_rename_modal.select_all = true,
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.tab_rename_modal
                        .insert(&text.replace(['\r', '\n'], " "));
                }
            }
            ("backspace", false) => self.tab_rename_modal.backspace(),
            _ if !cmd && !ctrl => {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.tab_rename_modal.insert(text);
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    pub(super) fn render_tab_rename_modal(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let value = &self.tab_rename_modal.title;
        let selected_all = self.tab_rename_modal.select_all && !value.is_empty();
        let display = if value.is_empty() {
            "▏ Leave blank to use automatic session title".to_owned()
        } else {
            format!("{value}▏")
        };

        let panel = div()
            .id("tab-rename-modal")
            .debug_selector(|| "tab-rename-modal".to_owned())
            .w(px(440.0))
            .max_w_full()
            .m_4()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .bg(rgb(chrome.bg_elevated))
            .border_1()
            .border_color(rgb(chrome.border))
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Rename Tab"),
                    )
                    .child(button(chrome, "tab-rename-cancel", "Close · Esc").on_click(
                        cx.listener(|view, _, window, cx| {
                            view.tab_rename_modal.close();
                            view.focus_handle.focus(window, cx);
                            cx.notify();
                        }),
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
                            .text_color(rgb(chrome.text_secondary))
                            .child("Tab Title (leave blank for automatic title)"),
                    )
                    .child(with_hit_target(
                        div()
                            .id("tab-rename-input")
                            .debug_selector(|| "tab-rename-input".to_owned())
                            .h(px(32.0))
                            .px_3()
                            .rounded_md()
                            .bg(rgb(chrome.bg_input))
                            .border_1()
                            .border_color(rgb(chrome.accent))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(rgb(if value.is_empty() {
                                chrome.text_muted
                            } else {
                                chrome.text_primary
                            }))
                            .when(selected_all, |box_el| box_el.bg(rgb(chrome.bg_active)))
                            .cursor_text()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(display),
                        "tab-rename-input",
                    )),
            )
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_muted))
                            .child("Enter Save · Esc Cancel"),
                    )
                    .child(with_hit_target(
                        div()
                            .id("tab-rename-submit")
                            .debug_selector(|| "tab-rename-submit".to_owned())
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(chrome.accent))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(chrome.bg_canvas))
                            .cursor_pointer()
                            .hover(move |s| s.opacity(0.9))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.focus_handle.focus(window, cx);
                                view.submit_tab_rename_modal();
                                cx.notify();
                            }))
                            .child("Save Title"),
                        "tab-rename-submit",
                    )),
            );

        with_hit_target(panel, "tab-rename-modal")
    }

    pub(super) fn toggle_zoom_focused_pane(&mut self) {
        if !self.surface.is_terminal() {
            return;
        }
        self.dragging_split = None;
        self.state.clear_text_focus();
        let pane_count = self.state.layout.active_tab().pane_count();
        if pane_count <= 1 {
            self.state.status_banner = Some("Zoom requires at least 2 split panes".to_owned());
            return;
        }
        match self.state.layout.toggle_zoom_focused_pane() {
            Some(_) => {
                self.state.status_banner = Some("Zoomed focused pane (⌘⇧↩ to restore)".to_owned());
            }
            None => {
                self.state.status_banner = Some("Restored split panes".to_owned());
            }
        }
        self.save_layout();
    }

    pub(super) fn swap_focused_pane(&mut self, dir: NavDirection) {
        if !self.surface.is_terminal() {
            return;
        }
        self.dragging_split = None;
        self.state.clear_text_focus();
        if self.state.layout.swap_focused_pane(dir).is_some() {
            self.save_layout();
            self.request_inspector_refresh(false);
        }
    }

    pub(super) fn equalize_active_splits(&mut self) {
        if !self.surface.is_terminal() {
            return;
        }
        self.dragging_split = None;
        if self.state.layout.equalize_splits() {
            self.save_layout();
            self.state.status_banner = Some("Equalized split ratios (50/50)".to_owned());
        }
    }

    pub(super) fn adjust_focused_split_ratio(&mut self, grow: bool) {
        if !self.surface.is_terminal() {
            return;
        }
        let delta = if grow {
            KEYBOARD_SPLIT_RESIZE_STEP
        } else {
            -KEYBOARD_SPLIT_RESIZE_STEP
        };
        if self.state.layout.adjust_focused_split_ratio(delta) {
            self.save_layout();
        }
    }

    pub(super) fn toggle_pin_active_tab(&mut self) {
        let tab_id = self.state.layout.active_tab().id;
        if let Some(pinned) = self.state.layout.toggle_pin_tab(tab_id) {
            self.save_layout();
            self.state.status_banner = Some(if pinned {
                "Pinned tab (protected from accidental close)".to_owned()
            } else {
                "Unpinned tab".to_owned()
            });
        }
    }

    pub(super) fn move_active_tab(&mut self, delta: isize) {
        if self.state.layout.move_active_tab(delta) {
            self.save_layout();
        }
    }

    pub(super) fn move_active_tab_to_space(&mut self, target_space_id: &SpaceId) {
        let tab_id = self.state.layout.active_tab().id;
        let target_name = self
            .state
            .layout
            .spaces
            .iter()
            .find(|s| &s.id == target_space_id)
            .map(|s| s.display_name())
            .unwrap_or_else(|| target_space_id.as_str().to_owned());
        match self.state.layout.move_tab_to_space(tab_id, target_space_id) {
            MoveTabOutcome::Moved {
                replacement_pane, ..
            } => {
                if let Some(repl) = replacement_pane {
                    self.panes.entry(repl).or_default();
                }
                self.show_terminal();
                self.dragging_split = None;
                self.dragging_tab = None;
                self.save_layout();
                self.sync_pane_attachments();
                self.request_inspector_refresh(false);
                self.state.status_banner = Some(format!("Moved tab to space {target_name}"));
            }
            MoveTabOutcome::MachineMismatch => {
                self.state.status_banner = Some(format!(
                    "Cannot move this tab to {target_name}: it runs on another machine"
                ));
            }
            MoveTabOutcome::AlreadyInSpace | MoveTabOutcome::NotFound => {}
        }
    }

    /// Resolves a clicked in-terminal session address (`t1`, `local:t2`, `<machine>:t3`):
    /// focuses its pane if mounted, otherwise opens it in a new tab.
    pub(super) fn jump_to_session_address(&mut self, raw_address: &str) {
        let remote_aliases = self.state.layout.remote_aliases();
        if let Some(resolved) = self
            .state
            .remote_sessions
            .resolve_address(raw_address, |alias| remote_aliases.contains(alias))
        {
            match resolved {
                Ok(key) => self.open_remote_session(key),
                Err(reason) => self.state.status_banner = Some(reason),
            }
            return;
        }
        match resolve_address_target(raw_address, &self.state.sessions, &self.state.layout) {
            AddressJumpOutcome::FocusPane {
                pane_id,
                session_id,
            } => {
                self.show_terminal();
                self.state.layout.focus_pane(pane_id);
                self.state.mark_session_read(&session_id);
                self.record_recent_destination(Destination::Terminal(session_id));
                self.save_layout();
                self.sync_pane_attachments();
                self.request_inspector_refresh(false);
                self.state.status_banner = Some(format!("Jumped to {raw_address}"));
            }
            AddressJumpOutcome::OpenInTab { session_id } => {
                self.ensure_local_space_active();
                let (_tab_id, pane_id) = self.state.layout.open_session_in_new_tab(&session_id);
                self.show_terminal();
                self.ensure_pane_runtimes();
                self.assign_and_attach(pane_id, session_id.clone());
                self.record_recent_destination(Destination::Terminal(session_id));
                self.state.status_banner = Some(format!("Opened {raw_address} in new tab"));
            }
            AddressJumpOutcome::NotFound { reason, .. } => {
                self.state.status_banner = Some(reason);
            }
        }
    }
}

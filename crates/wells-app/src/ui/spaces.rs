//! Project Spaces sidebar switcher and modal form (`F27`, ADR-0017).

use gpui::{Context, Div, FontWeight, KeyDownEvent, MouseButton, div, prelude::*, px, rgb};
use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

use super::space_scope::{folder_name, resolve_space_folder};
use super::team_workspace::button;
use super::{PaneRuntime, WellsAppView, with_hit_target};
use crate::backend::BackendCommand;
use crate::layout::{CloseSpaceOutcome, SpaceId};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum SpaceModalMode {
    #[default]
    Create,
    Rename(SpaceId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SpaceModalField {
    #[default]
    Name,
    Cwd,
    Machine,
}

#[derive(Default)]
pub(super) struct SpaceModalState {
    pub(super) open: bool,
    pub(super) mode: SpaceModalMode,
    pub(super) name: String,
    pub(super) default_cwd: String,
    pub(super) machine: String,
    pub(super) focus: SpaceModalField,
    pub(super) select_all: bool,
    pub(super) error: Option<String>,
}

impl SpaceModalState {
    pub(super) fn open_create(&mut self, suggested_cwd: Option<String>) {
        self.open = true;
        self.mode = SpaceModalMode::Create;
        self.name.clear();
        self.default_cwd = suggested_cwd.unwrap_or_default();
        self.machine.clear();
        self.focus = SpaceModalField::Cwd;
        self.select_all = !self.default_cwd.is_empty();
        self.error = None;
    }

    pub(super) fn open_rename(&mut self, id: SpaceId, current_name: String) {
        self.open = true;
        self.mode = SpaceModalMode::Rename(id);
        self.name = current_name;
        self.default_cwd.clear();
        self.machine.clear();
        self.focus = SpaceModalField::Name;
        self.select_all = true;
        self.error = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.select_all = false;
        self.error = None;
    }

    fn is_rename(&self) -> bool {
        matches!(self.mode, SpaceModalMode::Rename(_))
    }

    fn cycle_focus(&mut self, reverse: bool) {
        if self.is_rename() {
            self.focus = SpaceModalField::Name;
            return;
        }
        self.select_all = false;
        self.focus = match (self.focus, reverse) {
            (SpaceModalField::Cwd, false) => SpaceModalField::Name,
            (SpaceModalField::Name, false) => SpaceModalField::Machine,
            (SpaceModalField::Machine, false) => SpaceModalField::Cwd,
            (SpaceModalField::Cwd, true) => SpaceModalField::Machine,
            (SpaceModalField::Name, true) => SpaceModalField::Cwd,
            (SpaceModalField::Machine, true) => SpaceModalField::Name,
        };
    }

    fn active_field_mut(&mut self) -> &mut String {
        match self.focus {
            SpaceModalField::Name => &mut self.name,
            SpaceModalField::Cwd => &mut self.default_cwd,
            SpaceModalField::Machine => &mut self.machine,
        }
    }

    pub(super) fn insert(&mut self, text: &str) {
        if std::mem::take(&mut self.select_all) {
            self.active_field_mut().clear();
        }
        self.active_field_mut().push_str(text);
        self.error = None;
    }

    fn backspace(&mut self) {
        if std::mem::take(&mut self.select_all) {
            self.active_field_mut().clear();
        } else {
            self.active_field_mut().pop();
        }
        self.error = None;
    }
}

impl WellsAppView {
    pub(super) fn open_create_space_modal(&mut self) {
        let suggested_cwd = self.state.focused_session_cwd();
        self.close_overlays();
        self.space_modal.open_create(suggested_cwd);
    }

    pub(super) fn open_rename_space_modal(&mut self) {
        let active = self.state.layout.active_space();
        let id = active.id.clone();
        let name = active.name.clone();
        self.close_overlays();
        self.space_modal.open_rename(id, name);
    }

    pub(super) fn select_workspace_space(&mut self, index: usize) {
        if self.state.layout.select_space(index) {
            if let Some(session_id) = self.state.layout.active_session_id().map(str::to_owned) {
                self.state.mark_session_read(&session_id);
            }
            self.show_terminal();
            self.dragging_split = None;
            self.selecting_pane = None;
            self.state.clear_text_focus();
            self.save_layout();
            self.sync_pane_attachments();
            self.request_inspector_refresh(false);
        }
    }

    pub(super) fn select_workspace_space_by_id(&mut self, id: &SpaceId) {
        if let Some(index) = self
            .state
            .layout
            .spaces
            .iter()
            .position(|space| &space.id == id)
        {
            self.select_workspace_space(index);
        }
    }

    pub(super) fn move_active_space(&mut self, delta: isize) {
        let current = self.state.layout.active_space;
        let len = self.state.layout.spaces.len();
        if len < 2 {
            return;
        }
        let target = current as isize + delta;
        if target < 0 || target >= len as isize {
            return;
        }
        if self.state.layout.reorder_space(current, target as usize) {
            self.save_layout();
        }
    }

    pub(super) fn delete_active_space(&mut self) {
        let active = self.state.layout.active_space();
        let id = active.id.clone();
        let name = active.name.clone();
        match self.state.layout.delete_space(&id) {
            CloseSpaceOutcome::ClosedSpace { detached, .. } => {
                self.dragging_split = None;
                self.selecting_pane = None;
                self.cleanup_detached_panes(detached);
                self.show_terminal();
                self.save_layout();
                self.sync_pane_attachments();
                self.request_inspector_refresh(false);
                self.state.status_banner =
                    Some(format!("Closed space {name} (sessions kept running)"));
            }
            CloseSpaceOutcome::CannotDeleteLast => {
                self.state.status_banner = Some("Cannot delete the last space".to_owned());
            }
            CloseSpaceOutcome::NotFound => {}
        }
    }

    fn resolve_new_space_fields(&self) -> Result<(String, Option<String>, Option<String>), String> {
        let machine = {
            let trimmed = self.space_modal.machine.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let raw_folder = self.space_modal.default_cwd.trim();
        let default_cwd = if machine.is_some() {
            (!raw_folder.is_empty()).then(|| raw_folder.to_owned())
        } else {
            resolve_space_folder(raw_folder)?
        };
        let typed_name = self.space_modal.name.trim();
        let name = if !typed_name.is_empty() {
            typed_name.to_owned()
        } else if let Some(folder) = default_cwd.as_deref() {
            folder_name(folder)
        } else {
            return Err("Choose a folder for this Space.".to_owned());
        };
        Ok((name, machine, default_cwd))
    }

    pub(super) fn submit_space_modal(&mut self) {
        match self.space_modal.mode.clone() {
            SpaceModalMode::Create => {
                let (name, machine, default_cwd) = match self.resolve_new_space_fields() {
                    Ok(fields) => fields,
                    Err(message) => {
                        self.space_modal.error = Some(message);
                        return;
                    }
                };
                let prev_pane = self.state.layout.focused_pane_id();
                let (cols, rows) = self
                    .panes
                    .get(&prev_pane)
                    .map(|rt| rt.measured)
                    .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));

                let (_space, pane_id) = self.state.layout.create_space(
                    name.clone(),
                    machine.clone(),
                    default_cwd.clone(),
                );
                let mut rt = PaneRuntime {
                    measured: (cols, rows),
                    ..PaneRuntime::default()
                };
                rt.grid.resize(cols, rows);
                self.panes.insert(pane_id, rt);
                self.space_modal.close();
                self.show_terminal();
                self.dragging_split = None;
                self.selecting_pane = None;
                self.save_layout();
                self.request_inspector_refresh(false);

                if self.state.daemon_connected && machine.is_none() {
                    self.spawning_panes.insert(pane_id);
                    self.backend.send(BackendCommand::SpawnIntoPane {
                        pane_id,
                        name: None,
                        command: Vec::new(),
                        cwd: default_cwd,
                        cols,
                        rows,
                    });
                }
                self.state.status_banner = Some(format!("Created space {name}"));
            }
            SpaceModalMode::Rename(id) => {
                let name = self.space_modal.name.trim().to_owned();
                if !name.is_empty() && self.state.layout.rename_space(&id, &name) {
                    self.space_modal.close();
                    self.save_layout();
                    self.state.status_banner = Some(format!("Renamed space to {name}"));
                } else {
                    self.space_modal.error = Some("Space name cannot be empty.".to_owned());
                }
            }
        }
    }

    pub(super) fn handle_space_modal_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.space_modal.open {
            return false;
        }
        cx.stop_propagation();
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let cmd = ks.modifiers.platform;
        let ctrl = ks.modifiers.control;
        let shift = ks.modifiers.shift;

        match (key, cmd) {
            ("escape", _) | ("w", true) => self.space_modal.close(),
            ("tab", false) => self.space_modal.cycle_focus(shift),
            ("enter" | "return", false) => self.submit_space_modal(),
            ("a", true) => self.space_modal.select_all = true,
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.space_modal.insert(&text.replace(['\r', '\n'], " "));
                }
            }
            ("backspace", false) => self.space_modal.backspace(),
            _ if !cmd && !ctrl => {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.space_modal.insert(text);
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    pub(super) fn render_space_modal(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let is_rename = self.space_modal.is_rename();
        let title = if is_rename {
            "Rename Space"
        } else {
            "New Space"
        };
        let submit_label = if is_rename {
            "Save Name"
        } else {
            "Create Space"
        };

        let render_field = |id: &'static str,
                            label: &'static str,
                            placeholder: &'static str,
                            value: &str,
                            field: SpaceModalField,
                            cx: &mut Context<Self>| {
            let focused = self.space_modal.focus == field;
            let selected_all = focused && self.space_modal.select_all && !value.is_empty();
            let display = if value.is_empty() {
                if focused {
                    format!("▏ {placeholder}")
                } else {
                    placeholder.to_owned()
                }
            } else if focused {
                format!("{value}▏")
            } else {
                value.to_owned()
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .child(label),
                )
                .child(with_hit_target(
                    div()
                        .id(id)
                        .debug_selector(move || id.to_owned())
                        .h(px(32.0))
                        .px_3()
                        .rounded_md()
                        .bg(rgb(chrome.bg_input))
                        .border_1()
                        .border_color(rgb(if focused {
                            chrome.accent
                        } else {
                            chrome.border
                        }))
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
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.focus_handle.focus(window, cx);
                            view.space_modal.focus = field;
                            view.space_modal.select_all = false;
                            cx.notify();
                        }))
                        .child(display),
                    id,
                ))
        };

        let mut panel = div()
            .id("space-modal")
            .debug_selector(|| "space-modal".to_owned())
            .w(px(460.0))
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
                            .child(title),
                    )
                    .child(button(chrome, "space-form-cancel", "Close · Esc").on_click(
                        cx.listener(|view, _, window, cx| {
                            view.space_modal.close();
                            view.focus_handle.focus(window, cx);
                            cx.notify();
                        }),
                    )),
            );

        if is_rename {
            panel = panel.child(render_field(
                "space-form-name",
                "Space Name",
                "e.g. Feature Dev, Debug Shell, Remote GPU",
                &self.space_modal.name,
                SpaceModalField::Name,
                cx,
            ));
        } else {
            panel = panel
                .child(render_field(
                    "space-form-cwd",
                    "Folder — the Space shows the teams working in it",
                    "~/Dev/project",
                    &self.space_modal.default_cwd,
                    SpaceModalField::Cwd,
                    cx,
                ))
                .child(render_field(
                    "space-form-name",
                    "Name (optional)",
                    "Defaults to the folder name",
                    &self.space_modal.name,
                    SpaceModalField::Name,
                    cx,
                ))
                .child(render_field(
                    "space-form-machine",
                    "Machine Alias (optional — blank for local)",
                    "local",
                    &self.space_modal.machine,
                    SpaceModalField::Machine,
                    cx,
                ));
        }

        panel =
            panel
                .when_some(self.space_modal.error.clone(), |modal, err| {
                    modal.child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.accent_red))
                            .child(err),
                    )
                })
                .child(
                    div()
                        .pt_1()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(rgb(chrome.text_muted)).child(
                            if is_rename {
                                "Enter Save · Esc Cancel"
                            } else {
                                "Tab Next Field · Enter Create · Esc Cancel"
                            },
                        ))
                        .child(with_hit_target(
                            div()
                                .id("space-form-submit")
                                .debug_selector(|| "space-form-submit".to_owned())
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
                                    view.submit_space_modal();
                                    cx.notify();
                                }))
                                .child(submit_label),
                            "space-form-submit",
                        )),
                );

        with_hit_target(panel, "space-modal")
    }
}

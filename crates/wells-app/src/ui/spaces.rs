//! Project Spaces sidebar switcher and modal form (`F27`, ADR-0017).

mod folder_field;
#[cfg(test)]
mod install_tests;
mod keys;
mod machine_field;
mod machine_view;
mod render;
#[cfg(test)]
pub(super) mod test_support;
#[cfg(test)]
mod tests;

pub(super) use machine_field::tone_color;
use tokio::sync::watch;
use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

use super::space_scope::resolve_space_folder;
use super::{PaneRuntime, WellsAppView};
use crate::layout::{CloseSpaceOutcome, SpaceId};
use crate::machines::{AddMachineForm, FolderBrowser, MachineChoice};
use crate::remote::load_machine;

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
    AddHost,
    AddUser,
    AddPort,
    AddAlias,
}

impl SpaceModalField {
    fn is_add(self) -> bool {
        matches!(
            self,
            Self::AddHost | Self::AddUser | Self::AddPort | Self::AddAlias
        )
    }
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
    pub(super) folder: FolderBrowser,
    folder_cancel: Option<watch::Sender<bool>>,
    pub(super) choices: Vec<MachineChoice>,
    pub(super) picker_highlight: usize,
    pub(super) add_form: Option<AddMachineForm>,
    pub(super) add_error: Option<String>,
    pub(super) recent: Vec<String>,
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
        self.add_form = None;
        self.add_error = None;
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
        self.add_form = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.select_all = false;
        self.error = None;
        self.add_form = None;
        self.add_error = None;
        self.cancel_listing();
    }

    pub(super) fn cancel_listing(&mut self) {
        if let Some(cancel) = self.folder_cancel.take() {
            let _ = cancel.send(true);
        }
    }

    fn fresh_cancel(&mut self) -> watch::Receiver<bool> {
        self.cancel_listing();
        let (tx, rx) = watch::channel(false);
        self.folder_cancel = Some(tx);
        rx
    }

    fn is_rename(&self) -> bool {
        matches!(self.mode, SpaceModalMode::Rename(_))
    }

    fn cycle_focus(&mut self, reverse: bool) {
        self.select_all = false;
        if self.is_rename() {
            self.focus = SpaceModalField::Name;
            return;
        }
        let order: &[SpaceModalField] = if self.focus.is_add() {
            &[
                SpaceModalField::AddHost,
                SpaceModalField::AddPort,
                SpaceModalField::AddUser,
                SpaceModalField::AddAlias,
            ]
        } else {
            &[
                SpaceModalField::Machine,
                SpaceModalField::Cwd,
                SpaceModalField::Name,
            ]
        };
        let index = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if reverse {
            (index + order.len() - 1) % order.len()
        } else {
            (index + 1) % order.len()
        };
        self.focus = order[next];
    }

    fn active_field_mut(&mut self) -> Option<&mut String> {
        let form = self.add_form.as_mut();
        match self.focus {
            SpaceModalField::Name => Some(&mut self.name),
            SpaceModalField::Cwd => Some(&mut self.default_cwd),
            SpaceModalField::Machine => None,
            SpaceModalField::AddHost => form.map(|f| &mut f.host),
            SpaceModalField::AddUser => form.map(|f| &mut f.user),
            SpaceModalField::AddPort => form.map(|f| &mut f.port),
            SpaceModalField::AddAlias => form.map(|f| &mut f.alias),
        }
    }

    pub(super) fn insert(&mut self, text: &str) {
        let clear = std::mem::take(&mut self.select_all);
        if let Some(field) = self.active_field_mut() {
            if clear {
                field.clear();
            }
            field.push_str(text);
        }
        self.error = None;
        self.add_error = None;
    }

    fn backspace(&mut self) {
        let clear = std::mem::take(&mut self.select_all);
        if let Some(field) = self.active_field_mut() {
            if clear {
                field.clear();
            } else {
                field.pop();
            }
        }
        self.error = None;
        self.add_error = None;
    }

    pub(super) fn is_remote(&self) -> bool {
        !self.machine.trim().is_empty()
    }
}

impl WellsAppView {
    pub(super) fn open_create_space_modal(&mut self, cx: &mut gpui::Context<Self>) {
        let suggested_cwd = self.state.focused_session_cwd();
        self.close_overlays();
        self.space_modal.open_create(suggested_cwd);
        self.prepare_space_machine_picker(None);
        self.refresh_space_folder_listing(cx);
    }

    pub(super) fn open_create_space_on_machine(
        &mut self,
        alias: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        self.close_overlays();
        self.space_modal.open_create(None);
        self.prepare_space_machine_picker(Some(alias));
        let index = crate::machines::index_of_alias(&self.space_modal.choices, alias);
        self.select_space_machine(index, cx);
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
            if let Some(session_id) = self
                .state
                .layout
                .active_local_session_id()
                .map(str::to_owned)
            {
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

    pub(super) fn delete_active_space(&mut self) {
        let active = self.state.layout.active_space();
        let id = active.id.clone();
        let name = active.display_name();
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

    fn resolve_local_space_folder(&self) -> Result<Option<String>, String> {
        let input = &self.space_modal.default_cwd;
        resolve_space_folder(&self.space_modal.folder.resolved_folder(input))
    }

    fn resolve_remote_space(&self, alias: &str) -> Result<(String, Option<String>), String> {
        let alias = load_machine(self.backend.paths(), alias)?.alias;
        match self.machines.states.get(&alias) {
            Some(state) => {
                if let Some(blocker) = state.create_blocker(&alias) {
                    return Err(blocker);
                }
            }
            None => return Err(format!("Test the connection to {alias} first.")),
        }
        let folder = self
            .space_modal
            .folder
            .resolved_folder(&self.space_modal.default_cwd);
        Ok((alias, (!folder.is_empty()).then_some(folder)))
    }

    fn resolve_new_space_fields(&self) -> Result<(String, Option<String>, Option<String>), String> {
        let (machine, default_cwd) = match self.space_modal.machine.trim() {
            "" => (None, self.resolve_local_space_folder()?),
            alias if alias.eq_ignore_ascii_case(wells_core::LOCAL_MACHINE_ALIAS) => {
                (None, self.resolve_local_space_folder()?)
            }
            alias => {
                let (alias, folder) = self.resolve_remote_space(alias)?;
                (Some(alias), folder)
            }
        };
        let name = self.space_modal.name.trim().to_owned();
        if name.is_empty() && default_cwd.is_none() {
            return Err("Choose a folder for this Space.".to_owned());
        }
        Ok((name, machine, default_cwd))
    }

    fn create_space_from_modal(&mut self) {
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
        let (_space, pane_id) =
            self.state
                .layout
                .create_space(name, machine.clone(), default_cwd.clone());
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
        if machine.is_some() || self.state.daemon_connected {
            self.spawn_into_pane(pane_id, default_cwd, (cols, rows));
        }
        let label = self.state.layout.active_space().display_name();
        self.state.status_banner = Some(format!("Created space {label}"));
    }

    pub(super) fn submit_space_modal(&mut self) {
        match self.space_modal.mode.clone() {
            SpaceModalMode::Create => self.create_space_from_modal(),
            SpaceModalMode::Rename(id) => {
                if self.state.layout.rename_space(&id, &self.space_modal.name) {
                    let name = self.state.layout.active_space().display_name();
                    self.space_modal.close();
                    self.save_layout();
                    self.state.status_banner = Some(format!("Renamed space to {name}"));
                } else {
                    self.space_modal.error = Some("This Space no longer exists.".to_owned());
                }
            }
        }
    }
}

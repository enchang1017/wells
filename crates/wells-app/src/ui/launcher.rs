use gpui::{PathPromptOptions, Stateful};
use wells_core::{AgentRegistry, TeamRecord};
use wells_protocol::AgentKind;

use super::*;
use crate::backend::{FolderLaunch, LaunchDestination, LaunchFolder};
use crate::launch::installed_agent_kinds;
use crate::state::split_command_line;
use folders::with_trailing_slash;

mod folders;
mod restore;
mod workflow;
#[cfg(test)]
mod workflow_tests;
mod workflow_view;

fn default_launcher_agent(
    adapters: &[wells_core::AgentAdapter],
    installed: Option<&HashSet<AgentKind>>,
) -> Option<AgentKind> {
    let Some(installed) = installed else {
        return Some(AgentKind::Claude);
    };
    if installed.contains(&AgentKind::Claude) {
        return Some(AgentKind::Claude);
    }
    adapters
        .iter()
        .map(|adapter| &adapter.kind)
        .find(|kind| **kind != AgentKind::Shell && installed.contains(*kind))
        .or_else(|| installed.get(&AgentKind::Shell))
        .cloned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LauncherField {
    #[default]
    Folder,
    Team,
    Name,
    Command,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Destination {
    Select,
    Standalone,
    #[default]
    NewTeam,
    Existing(String),
}

pub(super) struct Launcher {
    pub(super) open: bool,
    preferred_team: Option<String>,
    require_preferred_team: bool,
    folder: String,
    inspected: Option<LaunchFolder>,
    request_id: u64,
    use_team_folder: bool,
    checking: bool,
    destination: Destination,
    team_name: String,
    name: String,
    pub(super) agent: Option<AgentKind>,
    pub(super) installed_agents: Option<HashSet<AgentKind>>,
    command: String,
    field: LauncherField,
    select_all: bool,
    pending_pane: Option<(PaneId, u64)>,
    adopt_session_id: Option<String>,
    pending_adoption: bool,
    error: Option<String>,
    folder_suggestions: super::folder_complete::FolderSuggestions,
    folder_highlight: Option<usize>,
    pub(super) workflow: Option<workflow::WorkflowForm>,
    pub(super) last_workflow_launch: Option<FolderLaunch>,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            open: false,
            preferred_team: None,
            require_preferred_team: false,
            folder: String::new(),
            inspected: None,
            request_id: 0,
            use_team_folder: false,
            checking: false,
            destination: Destination::NewTeam,
            team_name: String::new(),
            name: String::new(),
            agent: Some(AgentKind::Claude),
            installed_agents: None,
            command: String::new(),
            field: LauncherField::Folder,
            select_all: false,
            pending_pane: None,
            adopt_session_id: None,
            pending_adoption: false,
            error: None,
            folder_suggestions: Default::default(),
            folder_highlight: None,
            workflow: None,
            last_workflow_launch: None,
        }
    }
}

impl Launcher {
    pub(super) fn can_dismiss(&self) -> bool {
        self.pending_pane.is_none() && !self.pending_adoption
    }

    fn field_mut(&mut self) -> &mut String {
        match self.field {
            LauncherField::Folder => &mut self.folder,
            LauncherField::Team => &mut self.team_name,
            LauncherField::Name => &mut self.name,
            LauncherField::Command => &mut self.command,
        }
    }

    fn focus(&mut self, field: LauncherField) {
        self.field = field;
        self.select_all = false;
    }

    fn cycle_focus(&mut self, reverse: bool) {
        if self.adopt_session_id.is_some() {
            if self.destination == Destination::NewTeam {
                self.focus(LauncherField::Team);
            }
            return;
        }
        let mut fields = vec![LauncherField::Folder];
        if self.destination == Destination::NewTeam {
            fields.push(LauncherField::Team);
        }
        fields.push(LauncherField::Name);
        if self.agent.is_none() {
            fields.push(LauncherField::Command);
        }
        let current = fields
            .iter()
            .position(|field| *field == self.field)
            .unwrap_or(0);
        let offset = if reverse { fields.len() - 1 } else { 1 };
        self.focus(fields[(current + offset) % fields.len()]);
    }

    fn apply_folder(&mut self, folder: LaunchFolder) {
        let preferred = self.preferred_team.as_deref();
        self.destination = folder
            .teams
            .iter()
            .find(|team| Some(team.team_id.as_str()) == preferred)
            .or_else(|| {
                (!self.require_preferred_team)
                    .then(|| folder.teams.first())
                    .flatten()
            })
            .map(|team| Destination::Existing(team.team_id.clone()))
            .unwrap_or(if self.require_preferred_team {
                Destination::Select
            } else {
                Destination::NewTeam
            });
        if self.adopt_session_id.is_some() {
            // Adoption must always be an explicit user choice, even when there is only one team.
            self.destination = Destination::Select;
        }
        self.inspected = Some(folder);
        if self.destination != Destination::NewTeam && self.field == LauncherField::Team {
            self.focus(LauncherField::Folder);
        }
    }

    fn suggested_team_name(&self) -> String {
        let Some(folder) = &self.inspected else {
            return "Team".into();
        };
        let base = std::path::Path::new(&folder.cwd)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("Team");
        if !folder.teams.iter().any(|team| team.name == base) {
            return base.to_owned();
        }
        (2..)
            .map(|number| format!("{base} {number}"))
            .find(|candidate| !folder.teams.iter().any(|team| &team.name == candidate))
            .unwrap_or_else(|| base.to_owned())
    }

    fn request(&self, registry: &AgentRegistry) -> Result<FolderLaunch, String> {
        let folder = self
            .inspected
            .as_ref()
            .ok_or("Choose a valid working folder.")?;
        let destination = match &self.destination {
            Destination::Select => {
                return Err("Choose a team or launch a standalone session.".into());
            }
            Destination::Standalone => LaunchDestination::Standalone,
            Destination::NewTeam => {
                let label = self.team_name.trim();
                let label = if label.is_empty() {
                    self.suggested_team_name()
                } else {
                    label.to_owned()
                };
                if folder.teams.iter().any(|team| team.name == label) {
                    return Err("Choose a team name that is distinct within this folder.".into());
                }
                LaunchDestination::NewTeam(label)
            }
            Destination::Existing(id) => LaunchDestination::ExistingTeam(id.clone()),
        };
        let command = match &self.agent {
            None => {
                let command = split_command_line(&self.command);
                if command.first().is_none_or(String::is_empty) {
                    return Err("Enter the command to launch.".into());
                }
                command
            }
            Some(AgentKind::Shell) => Vec::new(),
            Some(kind) => {
                let adapter = registry
                    .get(kind)
                    .ok_or("The selected CLI is unavailable.")?;
                vec![adapter.cli_binary.clone()]
            }
        };
        let name = self.name.trim();
        Ok(FolderLaunch {
            cwd: folder.cwd.clone(),
            destination,
            name: (!name.is_empty()).then(|| name.to_owned()),
            command,
            agent_kind: self.agent.clone(),
            extras: None,
        })
    }
}

impl WellsAppView {
    pub(super) fn open_adopt_launcher(&mut self, session_id: String, cwd: String) {
        if self.launcher.pending_pane.is_some() || self.launcher.pending_adoption {
            return;
        }
        self.close_overlays();
        self.launcher = Launcher {
            open: true,
            folder: cwd,
            adopt_session_id: Some(session_id),
            select_all: false,
            ..Launcher::default()
        };
        self.backend.send(BackendCommand::RefreshHistory);
        self.inspect_launcher_folder(false);
    }

    pub(super) fn open_launcher(&mut self, team_id: Option<String>) {
        if self.launcher.pending_pane.is_some() {
            return;
        }
        if let Some(alias) = self.state.layout.active_space().scope().alias() {
            self.state.status_banner = Some(format!(
                "The agent launcher starts agents on this Mac. In the {alias} Space, press ⌘T \
                 for a remote shell and start the agent there."
            ));
            return;
        }
        self.close_overlays();
        let require_preferred_team = team_id.is_some();
        let preferred_team = team_id.or_else(|| self.selected_team_id().map(str::to_owned));
        let folder = preferred_team
            .as_deref()
            .and_then(|id| self.team_launch_folder(id))
            .or_else(|| self.state.layout.active_space().default_cwd.clone())
            .or_else(|| self.state.focused_session_cwd())
            .or_else(|| std::env::var("HOME").ok())
            .map(with_trailing_slash)
            .unwrap_or_default();

        let installed_agents = self
            .backend
            .login_path()
            .map(|path| installed_agent_kinds(self.state.registry.list(), path));
        let agent = default_launcher_agent(self.state.registry.list(), installed_agents.as_ref());
        self.launcher = Launcher {
            open: true,
            folder,
            preferred_team,
            require_preferred_team,
            request_id: self.launcher.request_id,
            select_all: true,
            agent,
            installed_agents,
            ..Launcher::default()
        };
        self.backend.send(BackendCommand::RefreshHistory);
        self.inspect_launcher_folder(true);
    }

    pub(super) fn prefill_launcher_folder(&mut self, folder: String) {
        self.launcher.folder = with_trailing_slash(folder);
        self.launcher.select_all = false;
        self.launcher.require_preferred_team = false;
        self.inspect_launcher_folder(false);
    }

    fn team_launch_folder(&self, team_id: &str) -> Option<String> {
        self.state
            .history
            .teams
            .iter()
            .find(|team| team.team_id == team_id)
            .map(|team| team.cwd.clone())
            .or_else(|| {
                let members = || {
                    self.state
                        .sessions
                        .iter()
                        .filter(|s| s.meta.team_id.as_deref() == Some(team_id))
                };
                members()
                    .find(|s| s.meta.role == TeamRole::Lead)
                    .or_else(|| members().next())
                    .map(|s| s.cwd.clone())
            })
    }

    fn inspect_launcher_folder(&mut self, use_team_folder: bool) {
        let launcher = &mut self.launcher;
        launcher.inspected = None;
        launcher.error = None;
        launcher.request_id = launcher.request_id.wrapping_add(1);
        launcher.use_team_folder = use_team_folder && launcher.preferred_team.is_some();
        launcher.checking = (launcher.use_team_folder || !launcher.folder.trim().is_empty())
            && self.backend.send(BackendCommand::InspectLaunchFolder {
                request_id: launcher.request_id,
                cwd: launcher.folder.clone(),
                preferred_team: if launcher.use_team_folder {
                    launcher.preferred_team.clone()
                } else {
                    None
                },
            });
        self.refresh_folder_suggestions();
    }

    pub(super) fn apply_launcher_folder(
        &mut self,
        request_id: u64,
        result: Result<LaunchFolder, String>,
    ) {
        let launcher = &mut self.launcher;
        if request_id != launcher.request_id || !launcher.open {
            return;
        }
        launcher.checking = false;
        match result {
            Ok(folder) => {
                let refill = launcher.use_team_folder;
                if refill {
                    launcher.folder = with_trailing_slash(folder.cwd.clone());
                }
                launcher.apply_folder(folder);
                if refill {
                    self.refresh_folder_suggestions();
                }
            }
            Err(message) => launcher.error = Some(message),
        }
        if self.launcher.workflow.is_some() {
            self.reload_launcher_workflows();
        }
    }

    fn browse_launcher_folder(&mut self, cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a working folder".into()),
        });
        let request_id = self.launcher.request_id;
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(paths))) = chooser.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = view.update(cx, |view, cx| {
                    if view.launcher.open && view.launcher.request_id == request_id {
                        match path.into_os_string().into_string() {
                            Ok(folder) => {
                                view.launcher.folder = with_trailing_slash(folder);
                                view.launcher.require_preferred_team = false;
                                view.launcher.focus(LauncherField::Folder);
                                view.inspect_launcher_folder(false);
                            }
                            Err(_) => {
                                view.launcher.error =
                                    Some("The working folder path must be valid UTF-8.".into());
                            }
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn launcher_edit(&mut self, text: Option<&str>) {
        if self.launcher.adopt_session_id.is_some()
            && (self.launcher.field != LauncherField::Team
                || self.launcher.destination != Destination::NewTeam)
        {
            return;
        }
        let field = self.launcher.field;
        let replace = std::mem::take(&mut self.launcher.select_all);
        let value = self.launcher.field_mut();
        if replace {
            value.clear();
        }
        if let Some(text) = text {
            value.push_str(text);
        } else if !replace {
            value.pop();
        }
        if field == LauncherField::Folder {
            self.launcher.require_preferred_team = false;
            self.inspect_launcher_folder(false);
        } else {
            self.launcher.error = None;
        }
    }

    fn submit_launcher(&mut self) {
        if self.launcher.adopt_session_id.is_some() {
            self.submit_adoption();
            return;
        }
        if self.launcher.checking || self.launcher.pending_pane.is_some() {
            return;
        }
        if self.launcher.inspected.is_none() {
            self.launcher
                .error
                .get_or_insert_with(|| "Choose a working folder.".into());
            return;
        }
        if !self.state.daemon_connected {
            self.launcher.error = Some("Waiting for the Wells daemon to connect.".into());
            return;
        }
        let request = match self.launcher.request(&self.state.registry) {
            Ok(request) => request,
            Err(message) => {
                self.launcher.error = Some(message);
                return;
            }
        };
        self.launcher.error = None;
        self.launch_folder_in_new_tab(request);
    }

    pub(super) fn launch_folder_in_new_tab(&mut self, request: FolderLaunch) -> bool {
        let previous = self.state.layout.focused_pane_id();
        let previous_tab = self.state.layout.active_tab().id;
        let (cols, rows) = self
            .panes
            .get(&previous)
            .map(|runtime| runtime.measured)
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
        let (_, pane_id) = self.state.layout.new_tab(None);
        let mut runtime = PaneRuntime {
            measured: (cols, rows),
            ..PaneRuntime::default()
        };
        runtime.grid.resize(cols, rows);
        self.panes.insert(pane_id, runtime);
        self.spawning_panes.insert(pane_id);
        self.launcher.pending_pane = Some((pane_id, previous_tab));
        if self.backend.send(BackendCommand::LaunchIntoPane {
            pane_id,
            request,
            cols,
            rows,
        }) {
            return true;
        }
        self.spawning_panes.remove(&pane_id);
        self.launcher_spawn_failed(pane_id, "The Wells daemon connection is unavailable.");
        false
    }

    fn submit_adoption(&mut self) {
        if self.launcher.checking || self.launcher.pending_adoption {
            return;
        }
        let Some(session_id) = self.launcher.adopt_session_id.clone() else {
            return;
        };
        if !self.state.daemon_connected {
            self.launcher.error = Some("Waiting for the Wells daemon to connect.".into());
            return;
        }
        let team = match &self.launcher.destination {
            Destination::Existing(id) => (id.clone(), false),
            Destination::NewTeam => {
                let name = self.launcher.team_name.trim();
                let name = if name.is_empty() {
                    self.launcher.suggested_team_name()
                } else {
                    name.to_owned()
                };
                if self.launcher.inspected.as_ref().is_some_and(|folder| {
                    folder.teams.iter().any(|candidate| candidate.name == name)
                }) {
                    self.launcher.error = Some("Choose a distinct team name.".into());
                    return;
                }
                (name, true)
            }
            Destination::Select | Destination::Standalone => {
                self.launcher.error = Some("Choose a team to adopt this session into.".into());
                return;
            }
        };
        self.launcher.error = None;
        self.launcher.pending_adoption = self.backend.send(BackendCommand::AdoptSession {
            session_id,
            team: team.0,
            create_team: team.1,
        });
        if !self.launcher.pending_adoption {
            self.launcher.error = Some("The Wells daemon connection is unavailable.".into());
        }
    }

    pub(super) fn adoption_succeeded(&mut self, session: &SessionInfo) {
        if self.launcher.adopt_session_id.as_deref() == Some(session.id.as_str()) {
            self.launcher = Launcher::default();
            self.state.status_banner = Some("Session added to team".into());
        }
    }

    pub(super) fn adoption_failed(&mut self, session_id: &str, message: &str) {
        if self.launcher.adopt_session_id.as_deref() == Some(session_id) {
            self.launcher.pending_adoption = false;
            self.launcher.error = Some(message.to_owned());
        }
    }

    pub(super) fn launcher_spawned(&mut self, pane_id: PaneId) {
        if self
            .launcher
            .pending_pane
            .is_some_and(|(id, _)| id == pane_id)
        {
            self.launcher.pending_pane = None;
            self.launcher.open = false;
            self.show_terminal();
        }
    }

    pub(super) fn launcher_spawn_failed(&mut self, pane_id: PaneId, message: &str) {
        let Some((pending, previous_tab)) = self.launcher.pending_pane else {
            return;
        };
        if pending != pane_id {
            return;
        }
        self.launcher.pending_pane = None;
        self.launcher.error = Some(message.to_owned());
        if self.state.layout.contains_pane(pane_id)
            && let ClosePaneOutcome::ClosedTab { detached, .. } =
                self.state.layout.close_pane(pane_id)
        {
            self.cleanup_detached_panes(detached);
            if let Some(index) = self
                .state
                .layout
                .tabs()
                .iter()
                .position(|tab| tab.id == previous_tab)
            {
                self.state.layout.select_tab(index);
            }
        }
    }

    pub(super) fn handle_launcher_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.launcher.open {
            return false;
        }
        cx.stop_propagation();
        if self.launcher.pending_pane.is_some() || self.launcher.pending_adoption {
            return true;
        }
        let key = &event.keystroke;
        if self.launcher.workflow.is_some() && self.handle_workflow_key(key, cx) {
            cx.notify();
            return true;
        }
        if self.handle_folder_key(key.key.as_str(), key.modifiers.shift) {
            cx.notify();
            return true;
        }
        match key.key.as_str() {
            "escape" => self.launcher.open = false,
            "tab" => self.launcher.cycle_focus(key.modifiers.shift),
            "a" if key.modifiers.platform => self.launcher.select_all = true,
            "c" if key.modifiers.platform && self.launcher.select_all => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.launcher.field_mut().clone()));
            }
            "v" if key.modifiers.platform => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let text = text.replace(['\r', '\n'], " ");
                    if !self.paste_workflow_text(&text) {
                        self.launcher_edit(Some(&text));
                    }
                }
            }
            "enter" | "return" => self.submit_launcher(),
            "backspace" => self.launcher_edit(None),
            _ if !key.modifiers.control && !key.modifiers.platform => {
                if let Some(ch) = key
                    .key_char
                    .as_deref()
                    .or((key.key == "space").then_some(" "))
                    && !ch.is_empty()
                    && !ch.chars().any(char::is_control)
                {
                    self.launcher_edit(Some(ch));
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    pub(super) fn render_launcher(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let launcher = &self.launcher;
        let adopting = launcher.adopt_session_id.is_some();
        let workflow_mode = launcher.workflow.is_some() && !adopting;
        let pending = launcher.pending_pane.is_some() || launcher.pending_adoption;
        let can_submit = !pending
            && !launcher.checking
            && launcher.inspected.is_some()
            && launcher.destination != Destination::Select
            && (!adopting || launcher.destination != Destination::Standalone);
        let action = if pending {
            if adopting {
                "Adding…"
            } else {
                "Launching…"
            }
        } else {
            if adopting {
                match launcher.destination {
                    Destination::NewTeam => "Create Team & Add Session",
                    Destination::Existing(_) => "Add Session to Team",
                    _ => "Choose Team",
                }
            } else {
                match launcher.destination {
                    Destination::Select | Destination::Standalone => "Launch Session",
                    Destination::NewTeam => "Create Team & Launch",
                    Destination::Existing(_) => "Join Team & Launch",
                }
            }
        };

        workspace_overlay("folder-launcher-backdrop")
            .on_click(cx.listener(|view, _, _, cx| {
                if view.launcher.pending_pane.is_none() && !view.launcher.pending_adoption {
                    view.launcher.open = false;
                    cx.notify();
                }
            }))
            .child(with_hit_target(
                div()
                    .id("folder-launcher")
                    .debug_selector(|| "folder-launcher".to_owned())
                    .w(px(560.))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if adopting {
                                "Add Existing Session to Team"
                            } else if workflow_mode {
                                "Start Workflow"
                            } else if launcher.require_preferred_team {
                                "Add Teammate"
                            } else {
                                "Open Folder"
                            }),
                    )
                    .when(!adopting, |form| {
                        form.child(self.render_launcher_mode_toggle(cx))
                    })
                    .when(!adopting, |form| {
                        form.child(
                            div()
                                .flex()
                                .items_end()
                                .gap_2()
                                .child(self.launcher_input(
                                    LauncherField::Folder,
                                    "Working Folder",
                                    &launcher.folder,
                                    "/path/to/project",
                                    cx,
                                ))
                                .child(
                                    launcher_button(chrome, "launcher-browse", false)
                                        .h(px(33.))
                                        .child("Browse…")
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if view.launcher.pending_pane.is_none()
                                                && !view.launcher.pending_adoption
                                            {
                                                view.browse_launcher_folder(cx);
                                            }
                                        })),
                                ),
                        )
                    })
                    .when_some(
                        (!adopting)
                            .then(|| self.render_folder_suggestions(cx))
                            .flatten(),
                        |form, list| form.child(list),
                    )
                    .when_some(
                        launcher.inspected.as_ref().filter(|_| !workflow_mode),
                        |form, folder| {
                            form.child(self.render_launcher_destinations(
                                &folder.teams,
                                adopting,
                                cx,
                            ))
                        },
                    )
                    .when(
                        launcher.inspected.is_some()
                            && !workflow_mode
                            && launcher.destination == Destination::NewTeam,
                        |form| {
                            form.child(self.launcher_input(
                                LauncherField::Team,
                                "Team Name",
                                &launcher.team_name,
                                &launcher.suggested_team_name(),
                                cx,
                            ))
                        },
                    )
                    .when(!adopting && !workflow_mode, |form| {
                        form.child(self.render_launcher_agents(cx))
                    })
                    .when(workflow_mode, |form| {
                        form.child(self.render_launcher_workflow(cx))
                    })
                    .when(
                        !adopting && !workflow_mode && launcher.agent.is_none(),
                        |form| {
                            form.child(self.launcher_input(
                                LauncherField::Command,
                                "Command",
                                &launcher.command,
                                "Executable and arguments",
                                cx,
                            ))
                        },
                    )
                    .when(!adopting && !workflow_mode, |form| {
                        form.child(self.launcher_input(
                            LauncherField::Name,
                            "Session Name",
                            &launcher.name,
                            "Optional",
                            cx,
                        ))
                    })
                    .when(launcher.checking, |form| {
                        form.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.text_muted))
                                .child("Checking folder…"),
                        )
                    })
                    .when_some(launcher.error.as_ref(), |form, message| {
                        form.child(
                            div()
                                .text_xs()
                                .text_color(rgb(chrome.accent_red))
                                .child(message.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                launcher_button(chrome, "launcher-cancel", false)
                                    .child("Cancel")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if view.launcher.pending_pane.is_none()
                                            && !view.launcher.pending_adoption
                                        {
                                            view.launcher.open = false;
                                            view.focus_handle.focus(window, cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .when(!workflow_mode, |row| {
                                row.child(
                                    launcher_button(chrome, "launcher-submit", can_submit)
                                        .child(action)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.submit_launcher();
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(workflow_mode, |row| {
                                row.child(self.render_workflow_start_button(cx))
                            }),
                    ),
                "folder-launcher",
            ))
    }

    fn launcher_input(
        &self,
        field: LauncherField,
        title: &'static str,
        value: &str,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let focused = self.launcher.field == field;
        let selected = focused && self.launcher.select_all && !value.is_empty();
        let display = if value.is_empty() {
            if focused {
                format!("▏ {placeholder}")
            } else {
                placeholder.to_owned()
            }
        } else if focused && !selected {
            format!("{value}▏")
        } else {
            value.to_owned()
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(title),
            )
            .child(
                self.apply_mono_font(div())
                    .id(ElementId::Name(title.into()))
                    .w_full()
                    .h(px(33.))
                    .px_2()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .cursor_text()
                    .text_xs()
                    .border_1()
                    .border_color(rgb(if focused {
                        chrome.accent
                    } else {
                        chrome.border
                    }))
                    .bg(rgb(if selected {
                        chrome.bg_active
                    } else {
                        chrome.bg_input
                    }))
                    .text_color(rgb(if value.is_empty() {
                        chrome.text_muted
                    } else {
                        chrome.text_primary
                    }))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.launcher.pending_pane.is_none() && !view.launcher.pending_adoption {
                            view.focus_handle.focus(window, cx);
                            view.launcher.focus(field);
                            if let Some(form) = view.launcher.workflow.as_mut() {
                                form.focus = None;
                            }
                            cx.notify();
                        }
                    }))
                    .child(display),
            )
    }

    fn render_launcher_destinations(
        &self,
        teams: &[TeamRecord],
        adopting: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child("Team"),
            )
            .child(
                div()
                    .id("launcher-team-list")
                    .max_h(px(107.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(teams.iter().map(|team| {
                        self.launcher_destination_button(
                            format!("launcher-team-{}", team.team_id).into(),
                            format!("{} · {}", team.name, team.team_id),
                            Destination::Existing(team.team_id.clone()),
                            cx,
                        )
                    }))
                    .child(self.launcher_destination_button(
                        "launcher-new-team".into(),
                        "New Team".into(),
                        Destination::NewTeam,
                        cx,
                    ))
                    .when(!adopting, |list| {
                        list.child(self.launcher_destination_button(
                            "launcher-standalone".into(),
                            "Standalone".into(),
                            Destination::Standalone,
                            cx,
                        ))
                    }),
            )
    }

    fn launcher_destination_button(
        &self,
        id: ElementId,
        label: String,
        destination: Destination,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        launcher_button(chrome, id, self.launcher.destination == destination)
            .child(label)
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.launcher.pending_pane.is_none() {
                    view.launcher.destination = destination.clone();
                    view.launcher.error = None;
                    if view.launcher.adopt_session_id.is_some() {
                        if destination == Destination::NewTeam {
                            view.launcher.focus(LauncherField::Team);
                        } else {
                            view.launcher.focus(LauncherField::Folder);
                        }
                    } else if view.launcher.field == LauncherField::Team
                        && destination != Destination::NewTeam
                    {
                        view.launcher.focus(LauncherField::Folder);
                    }
                    cx.notify();
                }
            }))
    }

    fn render_launcher_agents(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child("CLI"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.state.registry.list().iter().map(|adapter| {
                        let kind = adapter.kind.clone();
                        let label = adapter.display_name.clone();
                        let installed = self
                            .launcher
                            .installed_agents
                            .as_ref()
                            .is_none_or(|kinds| kinds.contains(&kind));
                        let missing_tip: SharedString = format!(
                            "{} is not installed (`{}` not found on PATH)",
                            label, adapter.cli_binary
                        )
                        .into();
                        launcher_button(
                            chrome,
                            ElementId::Name(format!("launcher-agent-{}", kind.as_str()).into()),
                            self.launcher.agent.as_ref() == Some(&kind),
                        )
                        .when(!installed, |button| {
                            button.opacity(0.4).cursor_default().tooltip(move |_, cx| {
                                cx.new(|_| TextTooltip(missing_tip.clone())).into()
                            })
                        })
                        .child(super::brand::icon(&kind, 16.))
                        .child(label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if installed
                                && view.launcher.pending_pane.is_none()
                                && !view.launcher.pending_adoption
                            {
                                view.launcher.agent = Some(kind.clone());
                                view.launcher.error = None;
                                if view.launcher.field == LauncherField::Command {
                                    view.launcher.focus(LauncherField::Name);
                                }
                                cx.notify();
                            }
                        }))
                    }))
                    .child(
                        launcher_button(
                            chrome,
                            "launcher-agent-custom",
                            self.launcher.agent.is_none(),
                        )
                        .child("Custom Command")
                        .on_click(cx.listener(|view, _, _, cx| {
                            if view.launcher.pending_pane.is_none() {
                                view.launcher.agent = None;
                                view.launcher.error = None;
                                view.launcher.focus(LauncherField::Command);
                                cx.notify();
                            }
                        })),
                    ),
            )
    }
}

fn launcher_button(
    chrome: ThemePalette,
    id: impl Into<ElementId>,
    selected: bool,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let selector = match &id {
        ElementId::Name(name) => Some(name.to_string()),
        _ => None,
    };
    let el = div().id(id);
    let el = if let Some(selector) = selector {
        let target = selector.clone();
        with_hit_target(el.debug_selector(move || selector.clone()), target)
    } else {
        el
    };
    el.flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .cursor_pointer()
        .text_xs()
        .border_color(rgb(if selected {
            chrome.accent
        } else {
            chrome.border
        }))
        .bg(rgb(if selected {
            chrome.bg_active
        } else {
            chrome.bg_input
        }))
        .text_color(rgb(if selected {
            chrome.accent
        } else {
            chrome.text_primary
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_agent_falls_back_when_claude_is_missing() {
        let registry = AgentRegistry::builtin();
        let adapters = registry.list();
        assert_eq!(
            default_launcher_agent(adapters, None),
            Some(AgentKind::Claude)
        );
        let with_claude: HashSet<_> = [AgentKind::Claude, AgentKind::Shell].into();
        assert_eq!(
            default_launcher_agent(adapters, Some(&with_claude)),
            Some(AgentKind::Claude)
        );
        let codex_only: HashSet<_> = [AgentKind::Codex, AgentKind::Shell].into();
        assert_eq!(
            default_launcher_agent(adapters, Some(&codex_only)),
            Some(AgentKind::Codex)
        );
        let shell_only: HashSet<_> = [AgentKind::Shell].into();
        assert_eq!(
            default_launcher_agent(adapters, Some(&shell_only)),
            Some(AgentKind::Shell)
        );
    }

    fn team(id: &str, name: &str) -> TeamRecord {
        TeamRecord {
            schema_version: wells_core::TEAM_RECORD_SCHEMA_VERSION,
            team_id: id.into(),
            name: name.into(),
            cwd: "/project/wells".into(),
            lead_session_id: None,
            member_session_ids: Vec::new(),
            created_at_ms: 0,
            archived_at_ms: None,
            notes: None,
        }
    }

    #[test]
    fn launcher_prefers_the_matching_team_id_and_can_create_a_distinct_team() {
        let registry = AgentRegistry::builtin();
        let mut launcher = Launcher {
            preferred_team: Some("wells-first".into()),
            ..Launcher::default()
        };
        launcher.apply_folder(LaunchFolder {
            cwd: "/project/wells".into(),
            teams: vec![team("wells-second", "wells"), team("wells-first", "wells")],
        });

        let join = launcher.request(&registry).unwrap();
        assert_eq!(
            join.destination,
            LaunchDestination::ExistingTeam("wells-first".into())
        );
        assert_eq!(join.command, ["claude"]);

        launcher.destination = Destination::NewTeam;
        let create = launcher.request(&registry).unwrap();
        assert_eq!(
            create.destination,
            LaunchDestination::NewTeam("wells 2".into())
        );
        launcher.team_name = "wells".into();
        assert!(launcher.request(&registry).is_err());
    }

    #[test]
    fn launcher_preserves_custom_command_arguments_and_standalone_session_name() {
        let mut launcher = Launcher::default();
        launcher.apply_folder(LaunchFolder {
            cwd: "/project/wells".into(),
            teams: Vec::new(),
        });
        launcher.destination = Destination::Standalone;
        launcher.name = " local terminal ".into();
        launcher.agent = None;

        let registry = AgentRegistry::builtin();
        assert!(launcher.request(&registry).is_err());
        launcher.command = "/bin/echo 'hello world'".into();
        let request = launcher.request(&registry).unwrap();
        assert_eq!(request.destination, LaunchDestination::Standalone);
        assert_eq!(request.name.as_deref(), Some("local terminal"));
        assert_eq!(request.command, ["/bin/echo", "hello world"]);
        assert_eq!(request.agent_kind, None);
    }

    #[test]
    fn add_teammate_requires_a_choice_when_the_requested_team_is_absent() {
        let mut launcher = Launcher {
            preferred_team: Some("missing-team".into()),
            require_preferred_team: true,
            ..Launcher::default()
        };
        launcher.apply_folder(LaunchFolder {
            cwd: "/project/wells".into(),
            teams: vec![team("another-team", "Wells")],
        });
        assert_eq!(launcher.destination, Destination::Select);
        assert!(launcher.request(&AgentRegistry::builtin()).is_err());
    }

    #[test]
    fn adopting_session_requires_an_explicit_team_choice() {
        let mut launcher = Launcher {
            adopt_session_id: Some("stable-session-id".into()),
            ..Launcher::default()
        };
        launcher.apply_folder(LaunchFolder {
            cwd: "/project/wells".into(),
            teams: vec![team("existing-team", "Wells")],
        });

        assert_eq!(launcher.destination, Destination::Select);
        assert!(launcher.inspected.is_some());
    }
}

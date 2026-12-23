//! Desktop automation endpoint glue: answers `wells desktop` calls on the GPUI thread
//! (F41, ADR-0031).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{Bounds, Context, ParentElement, Pixels, Styled, Task, Window, canvas};
use objc2_app_kit::NSView;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use wells_core::desktop_control::{
    DesktopControlHub, DesktopReply, DesktopRequest, WindowRegistration,
};
use wells_core::{BINARY_VERSION, now_epoch_ms};
use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{
    DesktopActionsResult, DesktopCall, DesktopCaptureParams, DesktopCaptureResult,
    DesktopDiagnostic, DesktopDiagnosticsResult, DesktopMachineLink, DesktopRect,
    DesktopRedactRegion, DesktopRunActionParams, DesktopRunActionResult, DesktopSelection,
    DesktopSessionRef, DesktopSpaceRef, DesktopTabRef, DesktopWindowInfo, desktop_error_code,
};

use super::WellsAppView;
use super::team_model::Surface;
use crate::desktop_actions::{ActionEnvironment, describe_actions, prepare_action};
use crate::desktop_diagnostics::diagnostic;
use crate::keymap::ShortcutAction;

const DESKTOP_POLL_INTERVAL: Duration = Duration::from_millis(16);

pub(super) const REDACT_CONTENT: &str = "content";
pub(super) const REDACT_HISTORY: &str = "history";
pub(super) const REDACT_PALETTE: &str = "palette";
pub(super) const REDACT_AGENTS: &str = "agents_panel";
pub(super) const REDACT_LAUNCHER: &str = "launcher";
pub(super) const REDACT_ISSUES: &str = "issues";
pub(super) const REDACT_DEVTOOLS: &str = "devtools";

pub(super) type RedactRegions = Rc<RefCell<Vec<(&'static str, Bounds<Pixels>)>>>;

pub(super) struct DesktopControlState {
    registration: WindowRegistration,
    requests: Receiver<DesktopRequest>,
    _task: Task<()>,
}

pub(super) fn redactable<E: ParentElement>(
    el: E,
    kind: &'static str,
    regions: &RedactRegions,
) -> E {
    let regions = regions.clone();
    el.child(
        canvas(
            move |bounds, _window, _cx| regions.borrow_mut().push((kind, bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

fn rect(bounds: Bounds<Pixels>) -> DesktopRect {
    DesktopRect {
        x: bounds.origin.x.as_f32(),
        y: bounds.origin.y.as_f32(),
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> DesktopReply {
    serde_json::to_value(value).map_err(|err| JsonRpcError::internal_error(err.to_string()))
}

fn native_window_number(window: &Window) -> Option<u64> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    // SAFETY: AppKit handles from GPUI point at the window's live content `NSView`, and this
    // runs on the main thread that owns it.
    let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    let number = view.window()?.windowNumber();
    u64::try_from(number).ok().filter(|n| *n > 0)
}

fn window_id(window: &Window) -> u64 {
    window.window_handle().window_id().as_u64()
}

fn surface_parts(surface: &Surface) -> (&'static str, Option<String>) {
    match surface {
        Surface::Terminal => ("terminal", None),
        Surface::Dashboard(team) => ("dashboard", Some(team.clone())),
        Surface::Workflow(team) => ("workflow", Some(team.clone())),
        Surface::Git(team) => ("git", Some(team.clone()).filter(|t| !t.is_empty())),
        Surface::Activity { owner, .. } => ("activity", Some(owner.clone())),
    }
}

pub(super) fn expand_home(path: &str) -> String {
    match (path.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{home}{rest}")
        }
        _ => path.to_owned(),
    }
}

impl WellsAppView {
    /// Registers this window with the desktop control hub and starts draining its requests.
    pub fn attach_desktop_control(
        &mut self,
        hub: &DesktopControlHub,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (registration, requests) = hub.register(window_id(window));
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(DESKTOP_POLL_INTERVAL).await;
                let alive = this
                    .update_in(cx, |view, window, cx| {
                        view.drain_desktop_requests(window, cx)
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.desktop_control = Some(DesktopControlState {
            registration,
            requests,
            _task: task,
        });
    }

    fn drain_desktop_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.observe_diagnostics();
        let Some(control) = self.desktop_control.as_ref() else {
            return;
        };
        control.registration.set_active(window.is_window_active());
        let pending: Vec<DesktopRequest> = control.requests.try_iter().collect();
        if pending.is_empty() {
            return;
        }
        for request in pending {
            let reply = self.answer_desktop_call(&request.call, window, cx);
            if !request.respond(reply) {
                eprintln!("wells-app: desktop control client disconnected before the reply");
            }
        }
        self.observe_diagnostics();
        cx.notify();
    }

    pub(super) fn observe_diagnostics(&mut self) {
        let banner = self.state.status_banner.clone();
        self.diagnostic_log
            .observe_banner(banner.as_deref(), now_epoch_ms());
    }

    pub(super) fn answer_desktop_call(
        &mut self,
        call: &DesktopCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DesktopReply {
        match call {
            DesktopCall::Windows => to_value(&self.desktop_window_info(window)),
            DesktopCall::State => to_value(&self.desktop_selection(window)),
            DesktopCall::Actions => to_value(&DesktopActionsResult {
                window: window_id(window),
                actions: describe_actions(&self.keymap, &self.action_environment()),
            }),
            DesktopCall::RunAction(params) => self.run_desktop_action(params, window, cx),
            DesktopCall::Capture(params) => to_value(&self.desktop_capture(params, window)),
            DesktopCall::Diagnostics => to_value(&self.desktop_diagnostics(window)),
            DesktopCall::Ping => Err(JsonRpcError::invalid_request(
                "desktop.ping is answered by the control server",
            )),
        }
    }

    fn desktop_window_info(&self, window: &Window) -> DesktopWindowInfo {
        let selection = self.desktop_selection(window);
        DesktopWindowInfo {
            id: window_id(window),
            pid: std::process::id(),
            title: window.window_title(),
            bounds: rect(window.bounds()),
            scale_factor: window.scale_factor(),
            focused: window.is_window_active(),
            native_window_number: native_window_number(window),
            active_space: selection.space.name,
            active_tab: selection.tab.title,
        }
    }

    pub(super) fn blocking_overlay(&self) -> Option<&'static str> {
        if self.settings_open {
            Some("Settings")
        } else if self.space_modal.open {
            Some("Space dialog")
        } else if self.tab_rename_modal.open {
            Some("Rename Tab dialog")
        } else if self.launcher.open {
            Some("launcher")
        } else {
            None
        }
    }

    pub(super) fn action_environment(&self) -> ActionEnvironment {
        let pane = self.state.layout.focused_pane_id();
        let bound = self.state.layout.session_for_pane(pane);
        ActionEnvironment {
            blocking_overlay: self.blocking_overlay(),
            tab_count: self.state.layout.active_space().tabs.len(),
            focused_session_live: bound.is_some()
                && self.state.live_panes.get(&pane).map(String::as_str) == bound,
        }
    }

    fn open_overlays(&self) -> Vec<String> {
        [
            (self.palette.open, "palette"),
            (self.agents_panel.open, "agents_panel"),
            (self.state.history.open, "history"),
            (self.settings_open, "settings"),
            (self.space_modal.open, "space_dialog"),
            (self.tab_rename_modal.open, "rename_tab_dialog"),
            (self.launcher.open, "launcher"),
            (self.panels.issues.open, "issues"),
            (self.panels.devtools.open, "devtools"),
            (self.skill_open, "skill_guide"),
            (self.term_search.open, "terminal_search"),
        ]
        .into_iter()
        .filter(|(open, _)| *open)
        .map(|(_, name)| name.to_owned())
        .collect()
    }

    fn desktop_session_ref(&self, pane: crate::layout::PaneId) -> Option<DesktopSessionRef> {
        let key = self.state.layout.session_key_for_pane(pane)?;
        let info = self.state.session_by_key(&key);
        Some(DesktopSessionRef {
            name: info.and_then(|s| s.name.clone()),
            address: info.and_then(|s| s.address.clone()),
            state: info.map(|s| s.status.state.to_string()),
            attached: self.state.live_panes.get(&pane) == Some(&key.id),
            machine: key.scope.alias().map(str::to_owned),
            id: key.id,
        })
    }

    fn desktop_machine_links(&self) -> Vec<DesktopMachineLink> {
        self.remote
            .statuses()
            .map(|(alias, status)| DesktopMachineLink {
                alias: alias.to_owned(),
                state: status.state_name().to_owned(),
                label: status.label(),
                last_error: status.last_error().map(str::to_owned),
            })
            .collect()
    }

    pub(super) fn desktop_selection(&self, window: &Window) -> DesktopSelection {
        let layout = &self.state.layout;
        let space = layout.active_space();
        let tab_index = layout.active_tab_index();
        let tab = layout.active_tab();
        let pane = layout.focused_pane_id();
        let session = self.desktop_session_ref(pane);
        let title = tab
            .title
            .clone()
            .or_else(|| session.as_ref().and_then(|s| s.name.clone()))
            .unwrap_or_else(|| format!("Tab {}", tab_index + 1));
        let (surface, surface_team) = if self.git_view_open() {
            ("git", self.tool_team().map(str::to_owned))
        } else {
            surface_parts(&self.surface)
        };
        let (git_branch, review) = self.review_selection();
        let issue = self.issue_selection();
        DesktopSelection {
            window: window_id(window),
            surface: surface.to_owned(),
            surface_team,
            space: DesktopSpaceRef {
                id: space.id.as_str().to_owned(),
                name: space.display_name(),
                index: layout.active_space,
                count: layout.spaces.len(),
                machine: space.scope().alias().map(str::to_owned),
            },
            tab: DesktopTabRef {
                id: tab.id,
                title,
                index: tab_index,
                count: space.tabs.len(),
                pinned: tab.pinned,
            },
            focused_pane: pane.0,
            pane_count: tab.pane_count(),
            zoomed: layout.is_active_tab_zoomed(),
            session,
            sidebar_visible: self.sidebar_shown(),
            inspector_open: layout.inspector_open,
            layout: Some(self.layouts.profiles.active_name().to_owned()),
            inbox_unread: Some(self.inbox_unread_count()),
            devtools: self.devtools_state_summary(),
            git_branch,
            review,
            issue,
            overlays: self.open_overlays(),
            daemon_connected: self.state.daemon_connected,
            machines: self.desktop_machine_links(),
        }
    }

    fn run_desktop_action(
        &mut self,
        params: &DesktopRunActionParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DesktopReply {
        let prepared = prepare_action(
            &params.action_id,
            &params.params,
            &self.action_environment(),
        )?;
        let banner_before = self.state.status_banner.clone();
        let action = prepared.spec.action;
        let handled = match self.apply_parameterized_action(action, &prepared.params, cx) {
            Some(result) => result.map(|()| true)?,
            None => self.dispatch_shortcut_action(action, true, window, cx),
        };
        if !handled {
            return Err(JsonRpcError::new(
                desktop_error_code::ACTION_UNAVAILABLE,
                format!(
                    "{} is not available in the current context",
                    params.action_id
                ),
            ));
        }
        self.observe_diagnostics();
        let banner = self.state.status_banner.clone();
        to_value(&DesktopRunActionResult {
            action_id: params.action_id.clone(),
            window: window_id(window),
            status_banner: banner.filter(|b| Some(b) != banner_before.as_ref()),
            selection: self.desktop_selection(window),
        })
    }

    fn apply_parameterized_action(
        &mut self,
        action: ShortcutAction,
        params: &std::collections::BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), JsonRpcError>> {
        if crate::layout_profiles::is_layout_action(action) {
            return self
                .run_layout_action(action, params)
                .map(|result| result.map_err(action_failed));
        }
        if super::builtin_panels::is_panel_action(action) {
            return self
                .run_panel_action(action, params)
                .map(|result| result.map_err(action_failed));
        }
        if super::review_ui::is_review_action(action) {
            return self
                .run_review_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::issues_ui::is_issue_action(action) {
            return self
                .run_issue_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::provider_history_ui::is_history_action(action) {
            return self
                .run_history_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::herdr_import::is_migrate_action(action) {
            return self
                .run_migrate_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::skills::is_skills_action(action) {
            return self
                .run_skills_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::devtools_ui::is_devtools_action(action) {
            return self
                .run_devtools_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        if super::git_view::is_git_view_action(action) {
            return self
                .run_git_view_action(action, params, cx)
                .map(|result| result.map_err(action_failed));
        }
        match action {
            ShortcutAction::NewSpace => {
                let name = params.get("name")?;
                self.open_create_space_modal(cx);
                self.space_modal.name = name.clone();
                self.space_modal.select_all = false;
                self.submit_space_modal();
                Some(match self.space_modal.error.clone() {
                    Some(message) if self.space_modal.open => {
                        self.space_modal.close();
                        Err(action_failed(format!("space.new: {message}")))
                    }
                    _ => Ok(()),
                })
            }
            ShortcutAction::RenameTab => {
                let title = params.get("title")?;
                self.open_rename_active_tab_modal();
                self.tab_rename_modal.title = title.clone();
                self.tab_rename_modal.select_all = false;
                self.submit_tab_rename_modal();
                Some(Ok(()))
            }
            ShortcutAction::FindInTerminal => {
                let query = params.get("query")?;
                self.open_terminal_search();
                self.term_search.query = query.clone();
                self.recompute_terminal_search(true, true);
                Some(Ok(()))
            }
            ShortcutAction::ExtensionInvoke => {
                let extension = params.get("extension")?;
                let action_id = params.get("action")?;
                let panel = params.get("panel").map(String::as_str);
                Some(
                    self.invoke_extension_action(extension, action_id, panel)
                        .map_err(|err| action_failed(format!("extension.invoke: {err}"))),
                )
            }
            ShortcutAction::NewSession => {
                let cwd = params.get("cwd")?;
                self.open_launcher(None);
                self.prefill_launcher_folder(expand_home(cwd));
                Some(Ok(()))
            }
            _ => None,
        }
    }

    pub(super) fn desktop_capture(
        &self,
        params: &DesktopCaptureParams,
        window: &Window,
    ) -> DesktopCaptureResult {
        let redact_regions = if params.redact {
            self.redact_regions
                .borrow()
                .iter()
                .map(|(kind, bounds)| DesktopRedactRegion {
                    kind: (*kind).to_owned(),
                    rect: rect(*bounds),
                })
                .collect()
        } else {
            Vec::new()
        };
        DesktopCaptureResult {
            window: window_id(window),
            native_window_number: native_window_number(window),
            bounds: rect(window.bounds()),
            scale_factor: window.scale_factor(),
            redact_regions,
        }
    }

    fn current_diagnostics(&self) -> Vec<DesktopDiagnostic> {
        let mut current = Vec::new();
        if !self.state.daemon_connected {
            let socket = self.backend.paths().socket_path.display().to_string();
            current.push(diagnostic(
                "daemon",
                "error",
                &format!("not connected to the wells daemon at {socket}"),
                None,
            ));
        }
        let warnings = [
            ("daemon_version", self.state.daemon_version_warning.clone()),
            (
                "keymap",
                self.keymap_warning.as_ref().map(|w| w.summary.clone()),
            ),
            (
                "preferences",
                self.preferences_warning.as_ref().map(|w| w.summary.clone()),
            ),
            ("layouts", self.layouts.warning()),
            ("extensions", self.extension_warning()),
            ("space_dialog", self.space_modal.error.clone()),
            (
                "media_paste",
                self.media_paste_notice.as_ref().map(|n| n.title.clone()),
            ),
        ];
        for (source, message) in warnings {
            if let Some(message) = message {
                current.push(diagnostic(source, "warning", &message, None));
            }
        }
        if let Some(banner) = &self.state.status_banner {
            let severity = crate::desktop_diagnostics::classify_message(banner);
            current.push(diagnostic("status", severity, banner, None));
        }
        current
    }

    pub(super) fn desktop_diagnostics(&self, window: &Window) -> DesktopDiagnosticsResult {
        DesktopDiagnosticsResult {
            window: window_id(window),
            pid: std::process::id(),
            app_version: BINARY_VERSION.to_owned(),
            daemon_connected: self.state.daemon_connected,
            daemon_socket: self.backend.paths().socket_path.display().to_string(),
            current: self.current_diagnostics(),
            recent: self.diagnostic_log.recent(),
        }
    }
}

fn action_failed(message: String) -> JsonRpcError {
    JsonRpcError::new(desktop_error_code::ACTION_FAILED, message)
}

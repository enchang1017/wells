use gpui::{Context, KeyDownEvent, Window};

use super::WellsAppView;
use crate::keymap::{ActionContext, KeyChord, ShortcutAction};
use crate::tool_tab::ToolKind;

#[derive(Default)]
pub(super) struct ToolHost {
    pub(super) popup: Option<ToolKind>,
    pub(super) team: Option<String>,
    wanted: Option<ToolKind>,
}

impl ToolHost {
    pub(super) fn close_all(&mut self) {
        self.popup = None;
        self.team = None;
        self.wanted = None;
    }
}

const FLAGGED: [ToolKind; 3] = [ToolKind::Jira, ToolKind::DevTools, ToolKind::History];

const fn has_flag(kind: ToolKind) -> bool {
    matches!(
        kind,
        ToolKind::Jira | ToolKind::DevTools | ToolKind::History
    )
}

fn is_text_chord(key: &str) -> bool {
    matches!(
        key,
        "v" | "a" | "c" | "x" | "z" | "f" | "enter" | "return" | "backspace" | "left" | "right"
    )
}

impl WellsAppView {
    pub(super) fn tab_tool(&self) -> Option<ToolKind> {
        if self.surface.is_terminal() {
            self.state.layout.active_tool()
        } else {
            None
        }
    }

    pub(super) fn shown_tool(&self) -> Option<ToolKind> {
        self.tools.popup.or_else(|| self.tab_tool())
    }

    pub(super) fn tool_shown(&self, kind: ToolKind) -> bool {
        self.shown_tool() == Some(kind)
    }

    fn modal_overlay_open(&self) -> bool {
        self.palette.open
            || self.settings_open
            || self.launcher.open
            || self.agents_panel.open
            || self.skill_open
            || self.space_modal.open
            || self.tab_rename_modal.open
    }

    fn wanted_tool(&self) -> Option<ToolKind> {
        if self.modal_overlay_open() {
            None
        } else {
            self.shown_tool()
        }
    }

    pub(super) fn tool_team(&self) -> Option<&str> {
        match self.tools.popup {
            Some(ToolKind::Git) => self.tools.team.as_deref(),
            _ => None,
        }
    }

    fn tool_flag(&self, kind: ToolKind) -> bool {
        match kind {
            ToolKind::Jira => self.panels.issues.open,
            ToolKind::DevTools => self.panels.devtools.open,
            ToolKind::History => self.state.history.open,
            ToolKind::Git | ToolKind::Inbox => false,
        }
    }

    fn set_tool_flag(&mut self, kind: ToolKind, on: bool, cx: &mut Context<Self>) {
        match (kind, on) {
            (ToolKind::Jira, true) => {
                self.panels.issues.open = true;
                if self.panels.issues.list.is_none() && !self.panels.issues.loading {
                    self.search_issues(cx);
                }
            }
            (ToolKind::Jira, false) => self.panels.issues.close(),
            (ToolKind::DevTools, true) => {
                self.devtools_default_namespace();
                self.panels.devtools.open = true;
            }
            (ToolKind::DevTools, false) => self.panels.devtools.close(),
            (ToolKind::History, true) => {
                self.state.history.open_drawer();
                self.state.history.loading = true;
                self.backend.send(super::BackendCommand::RefreshHistory);
            }
            (ToolKind::History, false) => self.state.history.close(),
            (ToolKind::Git | ToolKind::Inbox, _) => {}
        }
    }

    fn focus_tool_tab(&mut self, kind: ToolKind) -> bool {
        let Some(index) = self.state.layout.tool_tab_index(kind) else {
            return false;
        };
        self.close_overlays();
        self.select_workspace_tab(index);
        true
    }

    pub(super) fn show_tool_popup(&mut self, kind: ToolKind, team: Option<String>) {
        if team.is_none() && self.focus_tool_tab(kind) {
            return;
        }
        self.close_overlays();
        self.tools.popup = Some(kind);
        self.tools.team = team.filter(|t| !t.is_empty());
        if kind == ToolKind::Git {
            self.panels.workbench.force_reload();
        }
    }

    pub(super) fn open_tool(&mut self, kind: ToolKind, cx: &mut Context<Self>) {
        self.show_tool_popup(kind, None);
        self.sync_tools(cx);
    }

    pub(super) fn toggle_tool(&mut self, kind: ToolKind, cx: &mut Context<Self>) {
        if self.tools.popup == Some(kind) {
            self.close_tool_popup(cx);
        } else {
            self.open_tool(kind, cx);
        }
    }

    pub(super) fn close_tool_popup(&mut self, cx: &mut Context<Self>) {
        self.tools.popup = None;
        self.tools.team = None;
        self.sync_tools(cx);
    }

    pub(super) fn pin_tool_popup(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.tools.popup.take() else {
            return;
        };
        self.tools.team = None;
        self.show_terminal();
        let index = self.state.layout.pin_tool(kind);
        self.select_workspace_tab(index);
        self.ensure_pane_runtimes();
        self.state.status_banner = Some(format!("Pinned {} as a tab", kind.label()));
        self.sync_tools(cx);
    }

    pub(super) fn unpin_tool_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.state.layout.active_tab_index();
        let Some(kind) = self.state.layout.tabs().get(index).and_then(|t| t.tool) else {
            return;
        };
        self.close_tab_by_index(index, window);
        self.tools.popup = Some(kind);
        self.sync_tools(cx);
    }

    pub(super) fn sync_tools(&mut self, cx: &mut Context<Self>) {
        self.promote_opened_tools();
        let wanted = self.wanted_tool();
        if let Some(kind) = wanted
            && self.tools.wanted == wanted
            && has_flag(kind)
            && !self.tool_flag(kind)
            && self.tools.popup == Some(kind)
        {
            self.tools.popup = None;
        }
        let wanted = self.wanted_tool();
        for kind in FLAGGED {
            if Some(kind) != wanted && self.tool_flag(kind) {
                self.set_tool_flag(kind, false, cx);
            }
        }
        if let Some(kind) = wanted
            && !self.tool_flag(kind)
        {
            self.set_tool_flag(kind, true, cx);
        }
        self.tools.wanted = wanted;
    }

    fn promote_opened_tools(&mut self) {
        if self.modal_overlay_open() {
            return;
        }
        let stale = self.tools.wanted;
        for kind in FLAGGED {
            if self.tool_flag(kind) && self.wanted_tool() != Some(kind) && stale != Some(kind) {
                match self.state.layout.tool_tab_index(kind) {
                    Some(index) => {
                        self.tools.popup = None;
                        self.select_workspace_tab(index);
                    }
                    None => self.tools.popup = Some(kind),
                }
            }
        }
    }

    pub(super) fn dispatch_tool_shortcut(
        &mut self,
        action: ShortcutAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let kind = match action {
            ShortcutAction::GitOpenView => ToolKind::Git,
            ShortcutAction::IssuesOpen => ToolKind::Jira,
            ShortcutAction::DevToolsOpen => ToolKind::DevTools,
            ShortcutAction::ToggleHistory => ToolKind::History,
            ShortcutAction::ClosePane if self.tools.popup.is_some() => {
                self.close_tool_popup(cx);
                return true;
            }
            ShortcutAction::ClosePane if self.tab_tool().is_some() => {
                let index = self.state.layout.active_tab_index();
                self.close_tab_by_index(index, window);
                self.sync_tools(cx);
                return true;
            }
            _ => return false,
        };
        self.toggle_tool(kind, cx);
        true
    }

    pub(super) fn handle_tool_chord(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.shown_tool().is_none() || self.modal_overlay_open() {
            return false;
        }
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        if !ks.modifiers.platform || is_text_chord(key) {
            return false;
        }
        let chord = KeyChord::from_gpui_keystroke(
            true,
            ks.modifiers.control,
            ks.modifiers.alt,
            ks.modifiers.shift,
            key,
            ks.key_char.as_deref(),
        );
        let Some(action) = chord.and_then(|c| {
            self.keymap
                .resolve_chord(&c, &[ActionContext::Workspace, ActionContext::Global])
        }) else {
            return false;
        };
        self.dispatch_shortcut_action(action, false, window, cx);
        self.sync_tools(cx);
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn handle_tool_popup_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(kind) = self.shown_tool() else {
            return false;
        };
        if has_flag(kind) || self.modal_overlay_open() {
            return false;
        }
        if event.keystroke.key == "escape" && self.tools.popup.is_some() {
            self.close_tool_popup(cx);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }
}

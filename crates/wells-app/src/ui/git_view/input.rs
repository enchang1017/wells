use gpui::{Context, KeyDownEvent};

use super::super::WellsAppView;
use super::GitField;

impl WellsAppView {
    pub(in crate::ui) fn git_text_focus(&self) -> Option<GitField> {
        self.panels.workbench.focus.filter(|_| self.git_view_open())
    }

    pub(in crate::ui) fn focus_git_field(&mut self, field: GitField) {
        self.state.clear_text_focus();
        self.panels.workbench.focus = Some(field);
    }

    pub(in crate::ui) fn git_view_insert(&mut self, text: &str) {
        let Some(field) = self.git_text_focus() else {
            return;
        };
        let text = if field.multiline() {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\r', '\n'], " ")
        };
        if let Some(value) = self.panels.workbench.field_mut(field) {
            value.push_str(&text);
        }
        self.after_git_edit(field);
    }

    fn after_git_edit(&mut self, field: GitField) {
        if field == GitField::Search {
            let query = self
                .panels
                .workbench
                .search
                .as_ref()
                .map(|s| s.query.clone())
                .unwrap_or_default();
            self.update_git_search(&query);
        }
    }

    fn git_view_backspace(&mut self, field: GitField) {
        if let Some(value) = self.panels.workbench.field_mut(field) {
            value.pop();
        }
        self.after_git_edit(field);
    }

    fn git_view_enter(&mut self, field: GitField, cmd: bool, shift: bool, cx: &mut Context<Self>) {
        match field {
            GitField::Summary | GitField::Description if cmd => self.commit_from_box(cx),
            GitField::Summary => self.focus_git_field(GitField::Description),
            GitField::Description | GitField::PrBody => self.git_view_insert_raw("\n"),
            GitField::Prompt => self.submit_git_prompt(cx),
            GitField::Search => self.step_git_search(!shift, cx),
            GitField::Filter => self.panels.workbench.focus = None,
            GitField::PrTitle => {}
        }
    }

    fn git_view_insert_raw(&mut self, text: &str) {
        if let Some(field) = self.git_text_focus()
            && let Some(value) = self.panels.workbench.field_mut(field)
        {
            value.push_str(text);
        }
    }

    fn git_field_escape(&mut self, field: GitField) {
        match field {
            GitField::Prompt => self.close_git_prompt(),
            GitField::Search => {
                self.panels.workbench.search = None;
                self.panels.workbench.focus = None;
            }
            _ => self.panels.workbench.focus = None,
        }
    }

    fn handle_git_field_key(
        &mut self,
        field: GitField,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let ks = &event.keystroke;
        let (key, cmd, ctrl) = (ks.key.as_str(), ks.modifiers.platform, ks.modifiers.control);
        match (key, cmd) {
            ("escape", _) => self.git_field_escape(field),
            ("enter" | "return", _) => self.git_view_enter(field, cmd, ks.modifiers.shift, cx),
            ("backspace", false) => self.git_view_backspace(field),
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.git_view_insert(&text);
                }
            }
            ("f", true) => self.open_git_search(),
            _ if !cmd && !ctrl => {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.git_view_insert(text);
                }
            }
            _ => return false,
        }
        true
    }

    fn git_overlay_open(&self) -> bool {
        self.palette.open
            || self.launcher.open
            || self.agents_panel.open
            || self.skill_open
            || self.settings_open
            || self.panels.issues.open
    }

    fn handle_git_nav_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let ks = &event.keystroke;
        let (key, cmd) = (ks.key.as_str(), ks.modifiers.platform);
        let plain = !cmd && !ks.modifiers.control && !ks.modifiers.alt;
        if self.panels.workbench.mode == super::GitMode::Changes {
            return key == "escape" && self.git_escape();
        }
        match key {
            "down" if plain => self.move_git_selection(true, cx),
            "up" if plain => self.move_git_selection(false, cx),
            "enter" | "return" if plain => self.open_git_selection(cx),
            "escape" => return self.git_escape(),
            "f" if cmd && !ks.modifiers.shift => self.open_git_search(),
            "/" if plain => self.open_git_search(),
            _ if ks.key_char.as_deref() == Some("/") && plain => self.open_git_search(),
            _ => return false,
        }
        true
    }

    /// Keys for the Git view: the focused text field first, then graph navigation (↑/↓, ↩,
    /// Esc, ⌘F or `/`). Other chords fall through.
    pub(in crate::ui) fn handle_git_view_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.git_view_open() || self.git_overlay_open() {
            return false;
        }
        let handled = match self.git_text_focus() {
            Some(field) => self.handle_git_field_key(field, event, cx),
            None => self.handle_git_nav_key(event, cx),
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
        handled
    }
}

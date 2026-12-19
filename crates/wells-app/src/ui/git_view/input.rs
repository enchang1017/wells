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
    }

    fn git_view_backspace(&mut self, field: GitField) {
        if let Some(value) = self.panels.workbench.field_mut(field) {
            value.pop();
        }
    }

    fn git_view_enter(&mut self, field: GitField, cmd: bool, cx: &mut Context<Self>) {
        match field {
            GitField::Message if cmd => self.commit_from_box(cx),
            GitField::Message | GitField::PrBody => self.git_view_insert_raw("\n"),
            GitField::BranchName => self.create_branch_from_box(cx),
            GitField::StashMessage => self.stash_from_box(cx),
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

    /// Keys for the focused workbench text field; other chords fall through.
    pub(in crate::ui) fn handle_git_view_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.git_text_focus() else {
            return false;
        };
        let ks = &event.keystroke;
        let (key, cmd, ctrl) = (ks.key.as_str(), ks.modifiers.platform, ks.modifiers.control);
        match (key, cmd) {
            ("escape", _) => self.panels.workbench.focus = None,
            ("enter" | "return", _) => self.git_view_enter(field, cmd, cx),
            ("backspace", false) => self.git_view_backspace(field),
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.git_view_insert(&text);
                }
            }
            _ if !cmd && !ctrl => {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.git_view_insert(text);
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }
}

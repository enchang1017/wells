use gpui::{Context, KeyDownEvent};

use super::super::WellsAppView;
use super::SpaceModalField;

impl WellsAppView {
    pub(in crate::ui) fn handle_space_modal_key(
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
        let (cmd, ctrl, shift) = (
            ks.modifiers.platform,
            ks.modifiers.control,
            ks.modifiers.shift,
        );
        let handled = match self.space_modal.focus {
            SpaceModalField::Machine if !cmd && !ctrl => self.handle_space_machine_key(key, cx),
            SpaceModalField::Cwd if !cmd && !ctrl => self.handle_space_folder_key(key, shift, cx),
            field if field.is_add() && !cmd && !ctrl => self.handle_space_add_key(key, cx),
            _ => false,
        };
        if !handled {
            self.handle_space_common_key(event, cx);
        }
        self.refresh_space_folder_listing(cx);
        cx.notify();
        true
    }

    fn handle_space_common_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let (cmd, ctrl, shift) = (
            ks.modifiers.platform,
            ks.modifiers.control,
            ks.modifiers.shift,
        );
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
    }

    fn handle_space_machine_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let count = self.space_modal.choices.len();
        if count == 0 {
            return false;
        }
        let current = self.space_modal.picker_highlight.min(count - 1);
        match key {
            "down" => self.space_modal.picker_highlight = (current + 1) % count,
            "up" => self.space_modal.picker_highlight = (current + count - 1) % count,
            "enter" | "return" | "space" => self.select_space_machine(current, cx),
            _ => return false,
        }
        true
    }

    fn handle_space_add_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "escape" => self.cancel_space_add_machine(),
            "enter" | "return" => self.submit_space_add_machine(cx),
            _ => return false,
        }
        true
    }

    fn handle_space_folder_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        let input = self.space_modal.default_cwd.clone();
        let folder = &mut self.space_modal.folder;
        match key {
            "down" | "up" => folder.move_highlight(&input, key == "down"),
            "enter" | "return" => match folder.enter_target(&input) {
                Some(path) => self.set_space_folder(path, cx),
                None => return false,
            },
            "tab" if !shift => match folder.complete(&input) {
                Some(path) => self.set_space_folder(path, cx),
                None => return false,
            },
            "backspace" if !self.space_modal.select_all => match folder.go_up(&input) {
                Some(path) => self.set_space_folder(path, cx),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}

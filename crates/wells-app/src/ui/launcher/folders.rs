use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};

use super::super::folder_complete::{FolderSuggestions, suggest};
use super::super::{WellsAppView, with_hit_target};
use super::LauncherField;

const LIST_MAX_PX: f32 = 180.0;
const ROW_PX: f32 = 26.0;

pub(super) fn with_trailing_slash(folder: String) -> String {
    if folder.is_empty() || folder.ends_with('/') {
        folder
    } else {
        format!("{folder}/")
    }
}

impl WellsAppView {
    pub(super) fn refresh_folder_suggestions(&mut self) {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        self.launcher.folder_suggestions = suggest(&self.launcher.folder, home.as_deref());
        self.launcher.folder_highlight = None;
    }

    pub(super) fn enter_suggested_folder(&mut self, path: String) {
        self.launcher.folder = path;
        self.launcher.select_all = false;
        self.launcher.require_preferred_team = false;
        self.launcher.focus(LauncherField::Folder);
        self.inspect_launcher_folder(false);
    }

    pub(super) fn handle_folder_key(&mut self, key: &str, shift: bool) -> bool {
        if self.launcher.field != LauncherField::Folder || self.launcher.adopt_session_id.is_some()
        {
            return false;
        }
        let count = self.launcher.folder_suggestions.names.len();
        let highlight = self.launcher.folder_highlight;
        match key {
            "down" if count > 0 => {
                self.launcher.folder_highlight = Some(highlight.map_or(0, |i| (i + 1) % count));
            }
            "up" if count > 0 => {
                self.launcher.folder_highlight =
                    Some(highlight.map_or(count - 1, |i| (i + count - 1) % count));
            }
            "tab" if !shift && count > 0 => self.complete_folder(),
            "enter" | "return" if highlight.is_some() => self.complete_folder(),
            _ => return false,
        }
        true
    }

    fn complete_folder(&mut self) {
        let suggestions = &self.launcher.folder_suggestions;
        match suggestions.complete(self.launcher.folder_highlight) {
            Some(path) => self.enter_suggested_folder(path),
            None => self.launcher.folder_highlight = Some(0),
        }
    }

    pub(super) fn render_folder_suggestions(&self, cx: &mut Context<Self>) -> Option<Div> {
        let launcher = &self.launcher;
        let suggestions: &FolderSuggestions = &launcher.folder_suggestions;
        if launcher.field != LauncherField::Folder || suggestions.names.is_empty() {
            return None;
        }
        let chrome = self.workspace_chrome();
        let rows = suggestions.names.iter().enumerate().map(|(index, name)| {
            let selected = launcher.folder_highlight == Some(index);
            let selector = format!("launcher-folder-{index}");
            let row = div()
                .id(selector.clone())
                .h(px(ROW_PX))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .rounded_sm()
                .cursor_pointer()
                .text_xs()
                .text_color(rgb(chrome.text_primary))
                .when(selected, |row| row.bg(rgb(chrome.bg_active)))
                .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(path) = view.launcher.folder_suggestions.path_of(index) {
                        view.enter_suggested_folder(path);
                    }
                    cx.notify();
                }))
                .child(div().text_color(rgb(chrome.text_muted)).child("▸"))
                .child(format!("{name}/"));
            with_hit_target(row, selector)
        });
        let list = div()
            .id("launcher-folder-list")
            .max_h(px(LIST_MAX_PX))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p_1()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(chrome.border))
            .children(rows);
        let hint = div()
            .text_xs()
            .text_color(rgb(chrome.text_muted))
            .child("Tab to complete · ↑↓ to pick · click a folder to open it");
        Some(
            self.apply_mono_font(div())
                .flex()
                .flex_col()
                .gap_1()
                .child(list)
                .child(hint),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Modifiers, TestAppContext, VisualContext, VisualTestContext, px, size};
    use wells_core::{RuntimePaths, pid_path_for_socket};
    use wells_test_harness::TestSandbox;

    use super::super::super::{HIT_TARGETS, WellsAppView};
    use super::LauncherField;

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn rendered(selector: &str) -> bool {
        HIT_TARGETS.with(|targets| targets.borrow().contains_key(selector))
    }

    fn click(cx: &mut VisualTestContext, selector: &str) {
        draw(cx);
        let target = HIT_TARGETS
            .with(|targets| targets.borrow().get(selector).copied())
            .unwrap_or_else(|| panic!("`{selector}` is not rendered"));
        cx.simulate_click(target.center(), Modifiers::none());
        draw(cx);
    }

    #[gpui::test]
    fn open_folder_lists_child_folders_and_completes_with_tab(cx: &mut TestAppContext) {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().join("tree");
        for dir in ["Projects", "Pictures", "Titan/Aqive"] {
            fs::create_dir_all(root.join(dir)).expect("dir");
        }
        let root = root.display().to_string();
        let paths = RuntimePaths {
            socket_path: sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(sandbox.socket_path()),
            state_dir: sandbox.state_dir().to_path_buf(),
            log_dir: sandbox.log_dir().to_path_buf(),
        };
        let layout = Some(sandbox.root_dir().join("layout.json"));
        let (view, cx) = cx
            .add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, layout, window, cx));
        let handle = cx.window_handle();
        cx.simulate_window_resize(handle, size(px(1280.0), px(820.0)));
        view.update(cx, |v, _| {
            v.open_launcher(None);
            v.prefill_launcher_folder(root.clone());
        });
        let folder =
            |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.launcher.folder.clone());
        assert_eq!(folder(cx), format!("{root}/"));
        draw(cx);
        assert!(rendered("launcher-folder-0") && rendered("launcher-folder-2"));

        cx.simulate_keystrokes("t tab");
        draw(cx);
        assert_eq!(folder(cx), format!("{root}/Titan/"));
        click(cx, "launcher-folder-0");
        assert_eq!(folder(cx), format!("{root}/Titan/Aqive/"));
        assert!(!rendered("launcher-folder-list"));

        view.update(cx, |v, _| v.prefill_launcher_folder(root.clone()));
        cx.simulate_keystrokes("down down enter");
        assert_eq!(folder(cx), format!("{root}/Projects/"));
        assert!(view.read_with(cx, |v, _| v.launcher.open));

        view.update(cx, |v, _| v.prefill_launcher_folder(format!("{root}/Pro")));
        cx.simulate_keystrokes("shift-tab");
        assert_ne!(
            view.read_with(cx, |v, _| v.launcher.field),
            LauncherField::Folder
        );
    }
}

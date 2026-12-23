use std::time::Duration;

use gpui::{AnyElement, Context, Div, MouseButton, Stateful, div, prelude::*, px, rgb};
use wells_core::dir_listing::DirListing;

use super::super::{WellsAppView, with_hit_target};
use super::SpaceModalField;
use super::render::InputSpec;
use crate::machines::{ListRequest, ListTarget};

pub(in crate::ui) const FOLDER_DEBOUNCE: Duration = Duration::from_millis(150);
const LIST_MAX_PX: f32 = 168.0;
const ROW_PX: f32 = 24.0;

impl WellsAppView {
    fn space_list_target(&self) -> Option<ListTarget> {
        let alias = self.space_modal.machine.trim();
        if alias.is_empty() {
            return Some(ListTarget::Local);
        }
        let reachable = self
            .machines
            .states
            .get(alias)
            .is_some_and(|state| state.ssh_reachable());
        let config = self.machines.config(alias)?.clone();
        reachable.then_some(ListTarget::Remote(config))
    }

    pub(in crate::ui) fn refresh_space_folder_listing(&mut self, cx: &mut Context<Self>) {
        if !self.space_modal.open || self.space_modal.is_rename() {
            return;
        }
        let input = self.space_modal.default_cwd.clone();
        if self.space_modal.folder.restore_cached(&input) {
            return;
        }
        let Some(dir) = self.space_modal.folder.needs_request(&input) else {
            return;
        };
        let Some(target) = self.space_list_target() else {
            return;
        };
        let request = self.space_modal.folder.begin(dir);
        let cancel = self.space_modal.fresh_cancel();
        let ops = self.machines.env.ops.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLDER_DEBOUNCE).await;
            let generation = request.generation;
            let current = this
                .update(cx, |view, _| view.space_modal.folder.is_current(generation))
                .unwrap_or(false);
            if !current {
                return;
            }
            let dir = request.dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move { ops.list_dirs(&target, &dir, cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_space_folder_listing(&request, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_space_folder_listing(
        &mut self,
        request: &ListRequest,
        result: Result<DirListing, String>,
        cx: &mut Context<Self>,
    ) {
        if self.space_modal.folder.apply(request, result) {
            self.refresh_space_folder_listing(cx);
        }
    }

    pub(super) fn set_space_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.space_modal.default_cwd = path;
        self.space_modal.select_all = false;
        self.space_modal.focus = SpaceModalField::Cwd;
        self.space_modal.folder.highlight = None;
        self.space_modal.error = None;
        self.refresh_space_folder_listing(cx);
    }

    fn render_space_folder_row(
        &self,
        index: usize,
        name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chrome = self.workspace_chrome();
        let selected = self.space_modal.folder.highlight == Some(index);
        let selector = format!("space-folder-{index}");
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
                let input = view.space_modal.default_cwd.clone();
                if let Some(path) = view.space_modal.folder.path_of(&input, index) {
                    view.set_space_folder(path, cx);
                }
                cx.notify();
            }))
            .child(div().text_color(rgb(chrome.text_muted)).child("▸"))
            .child(format!("{name}/"));
        with_hit_target(row, selector).into_any_element()
    }

    fn render_space_recent(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.space_modal.recent.is_empty() {
            return None;
        }
        let chrome = self.workspace_chrome();
        let chips = self
            .space_modal
            .recent
            .iter()
            .enumerate()
            .map(|(index, folder)| {
                let id = format!("space-recent-{index}");
                let path = format!("{}/", folder.trim_end_matches('/'));
                let chip = div()
                    .id(id.clone())
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .cursor_pointer()
                    .hover(move |chip| chip.bg(rgb(chrome.bg_hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_space_folder(path.clone(), cx);
                        cx.notify();
                    }))
                    .child(folder.clone());
                with_hit_target(chip, id)
            });
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child("Recent"),
                )
                .children(chips),
        )
    }

    fn space_folder_status(&self) -> Option<(bool, String)> {
        let modal = &self.space_modal;
        let input = modal.default_cwd.as_str();
        let browser = &modal.folder;
        if modal.is_remote() && self.space_list_target().is_none() {
            return Some((
                false,
                "Folders appear once the machine is connected.".to_owned(),
            ));
        }
        if browser.wanted_dir(input).is_none() {
            return Some((false, "Type a path that starts with / or ~/".to_owned()));
        }
        if let Some(error) = browser.error(input) {
            return Some((true, error.to_owned()));
        }
        if browser.is_loading(input) {
            return Some((false, "Loading folders…".to_owned()));
        }
        if browser.visible(input).is_empty() {
            return Some((false, "No folders here.".to_owned()));
        }
        browser.truncated(input).then(|| {
            (
                false,
                "Showing the first folders only. Type to narrow.".to_owned(),
            )
        })
    }

    fn render_space_folder_list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let input = self.space_modal.default_cwd.clone();
        let names: Vec<String> = self
            .space_modal
            .folder
            .visible(&input)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let rows: Vec<AnyElement> = names
            .iter()
            .enumerate()
            .map(|(index, name)| self.render_space_folder_row(index, name, cx))
            .collect();
        self.apply_mono_font(div())
            .id("space-folder-list")
            .max_h(px(LIST_MAX_PX))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p_1()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(chrome.border))
            .children(rows)
            .children(self.space_folder_status().map(|(is_error, text)| {
                div()
                    .id("space-folder-status")
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(if is_error {
                        chrome.accent_red
                    } else {
                        chrome.text_muted
                    }))
                    .child(text)
            }))
    }

    pub(super) fn render_space_folder_field(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let modal = &self.space_modal;
        let home = modal.folder.home().unwrap_or("~");
        let input = self.render_space_input(
            InputSpec {
                id: "space-form-cwd",
                label: "Folder — the Space shows the teams working in it",
                placeholder: format!("Home folder ({home}) — type / or ~/ to browse"),
                value: &modal.default_cwd,
                field: SpaceModalField::Cwd,
            },
            cx,
        );
        let mut column = div().flex().flex_col().gap_1().child(input);
        if modal.focus == SpaceModalField::Cwd {
            column = column.child(self.render_space_folder_list(cx)).child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child("↑↓ pick · Enter open · Tab complete · ⌫ at / goes up"),
            );
        }
        column.children(self.render_space_recent(cx))
    }
}

use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::super::team_workspace::button;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::SpaceModalField;
use crate::machines::last_segment;

pub(super) struct InputSpec<'a> {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) placeholder: String,
    pub(super) value: &'a str,
    pub(super) field: SpaceModalField,
}

pub(super) fn field_frame(chrome: ThemePalette, id: &'static str, focused: bool) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(30.0))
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
        .text_xs()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn labeled(chrome: ThemePalette, label: &'static str, field: impl IntoElement) -> Div {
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
        .child(field)
}

fn input_display(placeholder: String, value: &str, focused: bool) -> String {
    match (value.is_empty(), focused) {
        (true, true) => format!("▏ {placeholder}"),
        (true, false) => placeholder,
        (false, true) => format!("{value}▏"),
        (false, false) => value.to_owned(),
    }
}

impl<'a> InputSpec<'a> {
    pub(super) fn new(
        id: &'static str,
        label: &'static str,
        placeholder: &str,
        value: &'a str,
        field: SpaceModalField,
    ) -> Self {
        Self {
            id,
            label,
            placeholder: placeholder.to_owned(),
            value,
            field,
        }
    }
}

impl WellsAppView {
    pub(super) fn render_space_input(&self, spec: InputSpec<'_>, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let InputSpec {
            id,
            label,
            placeholder,
            value,
            field,
        } = spec;
        let focused = self.space_modal.focus == field;
        let selected_all = focused && self.space_modal.select_all && !value.is_empty();
        let input = field_frame(chrome, id, focused)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(rgb(if value.is_empty() {
                chrome.text_muted
            } else {
                chrome.text_primary
            }))
            .when(selected_all, |el| el.bg(rgb(chrome.bg_active)))
            .cursor_text()
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.space_modal.focus = field;
                view.space_modal.select_all = false;
                cx.notify();
            }))
            .child(input_display(placeholder, value, focused));
        labeled(chrome, label, with_hit_target(input, id))
    }

    fn render_space_header(&self, title: &'static str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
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
            .child(
                button(chrome, "space-form-cancel", "Close · Esc").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.space_modal.close();
                        view.focus_handle.focus(window, cx);
                        cx.notify();
                    },
                )),
            )
    }

    fn render_space_footer(&self, is_rename: bool, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let (hint, submit_label) = if is_rename {
            ("Enter Save · Esc Cancel", "Save Name")
        } else {
            ("Tab Next Field · Enter Create · Esc Cancel", "Create Space")
        };
        let submit = div()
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
            .child(submit_label);
        div()
            .pt_1()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(hint),
            )
            .child(with_hit_target(submit, "space-form-submit"))
    }

    fn render_space_name_input(&self, cx: &mut Context<Self>) -> Div {
        let modal = &self.space_modal;
        let placeholder = match last_segment(&modal.default_cwd) {
            Some(name) => format!("Defaults to {name}"),
            None => "Defaults to the folder name".to_owned(),
        };
        self.render_space_input(
            InputSpec {
                id: "space-form-name",
                label: if modal.is_rename() {
                    "Space Name"
                } else {
                    "Name (optional)"
                },
                placeholder,
                value: &modal.name,
                field: SpaceModalField::Name,
            },
            cx,
        )
    }

    pub(in crate::ui) fn render_space_modal(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let is_rename = self.space_modal.is_rename();
        let title = if is_rename {
            "Rename Space"
        } else {
            "New Space"
        };
        let mut panel = div()
            .id("space-modal")
            .debug_selector(|| "space-modal".to_owned())
            .w(px(520.0))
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
            .child(self.render_space_header(title, cx));
        if !is_rename {
            panel = panel
                .child(self.render_space_machine_field(cx))
                .child(self.render_space_folder_field(cx));
        }
        panel = panel
            .child(self.render_space_name_input(cx))
            .when_some(self.space_modal.error.clone(), |modal, err| {
                modal.child(
                    div()
                        .id("space-form-error")
                        .text_xs()
                        .text_color(rgb(chrome.accent_red))
                        .child(err),
                )
            })
            .child(self.render_space_footer(is_rename, cx));
        with_hit_target(panel, "space-modal")
    }
}

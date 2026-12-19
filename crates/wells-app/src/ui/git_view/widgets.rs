use std::sync::{Arc, LazyLock};

use gpui::{
    Context, Div, FontWeight, Image, ImageFormat, InteractiveElement, MouseButton, Rgba,
    SharedString, Stateful, div, img, prelude::*, px, rgb, rgba,
};

use super::super::team_workspace::button;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::GitField;

pub(super) const LANE_COLORS: [u32; 8] = [
    0x58A6FF, 0x3FB950, 0xD29922, 0xDB61A2, 0xA371F7, 0x39C5CF, 0xF0883E, 0xE5534B,
];

pub(super) const fn lane_color(index: usize) -> u32 {
    LANE_COLORS[index % LANE_COLORS.len()]
}

pub(super) fn tint(color: u32, alpha: u8) -> Rgba {
    rgba((color << 8) | u32::from(alpha))
}

macro_rules! icon {
    ($name:ident, $file:literal) => {
        pub(super) static $name: LazyLock<Arc<Image>> = LazyLock::new(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!(concat!("../../../../../assets/ui/", $file)).to_vec(),
            ))
        });
    };
}

icon!(UNDO_ICON, "git-undo.svg");
icon!(PULL_ICON, "git-pull.svg");
icon!(PUSH_ICON, "git-push.svg");
icon!(FETCH_ICON, "git-fetch.svg");
icon!(BRANCH_ICON, "git-branch.svg");
icon!(STASH_ICON, "git-stash.svg");
icon!(POP_ICON, "git-pop.svg");
icon!(PR_ICON, "git-pr.svg");
icon!(SEARCH_ICON, "search.svg");

pub(super) fn stop<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn note(chrome: ThemePalette, selector: &str, text: impl Into<SharedString>) -> Div {
    with_hit_target(
        div()
            .px_3()
            .py(px(4.0))
            .text_xs()
            .text_color(rgb(chrome.text_muted))
            .child(text.into()),
        selector,
    )
}

pub(super) fn mono(text: impl Into<SharedString>, color: u32) -> Div {
    let text: SharedString = text.into();
    div()
        .text_xs()
        .font_family("Menlo")
        .whitespace_nowrap()
        .text_color(rgb(color))
        .child(if text.is_empty() { " ".into() } else { text })
}

pub(super) fn caption(chrome: ThemePalette, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .overflow_hidden()
        .text_color(rgb(chrome.text_muted))
        .child(text.into())
}

pub(super) fn tool_button(
    chrome: ThemePalette,
    selector: impl Into<SharedString>,
    icon: &Arc<Image>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    stop(button(
        chrome,
        selector,
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.0))
            .child(img(icon.clone()).size(px(16.0)))
            .child(div().text_size(px(10.5)).child(label)),
    ))
    .px(px(7.0))
    .py(px(3.0))
}

pub(super) fn small_button(
    chrome: ThemePalette,
    selector: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    stop(button(chrome, selector, label))
        .px(px(6.0))
        .py(px(1.0))
        .border_1()
        .border_color(rgb(chrome.border))
}

pub(super) fn primary_button(
    chrome: ThemePalette,
    selector: impl Into<SharedString>,
    label: impl Into<SharedString>,
    color: u32,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    stop(button(chrome, selector, label))
        .px_3()
        .border_1()
        .border_color(rgb(color))
        .bg(tint(color, 0x22))
        .text_color(rgb(color))
}

fn field_lines(value: &str, placeholder: &str, focused: bool) -> Vec<String> {
    let shown = match (value.is_empty(), focused) {
        (true, false) => placeholder.to_owned(),
        (true, true) => "▏".to_owned(),
        (false, true) => format!("{value}▏"),
        (false, false) => value.to_owned(),
    };
    shown.split('\n').map(str::to_owned).collect()
}

impl WellsAppView {
    pub(super) fn text_field(
        &self,
        field: GitField,
        selector: &'static str,
        value: &str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let focused = self.git_text_focus() == Some(field);
        let lines = field_lines(value, placeholder, focused);
        let color = if value.is_empty() {
            chrome.text_muted
        } else {
            chrome.text_primary
        };
        with_hit_target(
            stop(
                div()
                    .id(selector)
                    .debug_selector(move || selector.to_owned()),
            )
            .px_2()
            .py(px(5.0))
            .min_h(px(if field.multiline() { 72.0 } else { 28.0 }))
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused {
                chrome.accent
            } else {
                chrome.border
            }))
            .bg(rgb(chrome.bg_input))
            .text_xs()
            .text_color(rgb(color))
            .cursor_text()
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.focus_git_field(field);
                cx.notify();
            }))
            .children(
                lines
                    .into_iter()
                    .map(|l| div().child(if l.is_empty() { " ".to_owned() } else { l })),
            ),
            selector,
        )
    }
}

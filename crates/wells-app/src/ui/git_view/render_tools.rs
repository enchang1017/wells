use std::sync::{Arc, LazyLock};

use gpui::{
    Context, Div, Image, ImageFormat, SharedString, Stateful, div, img, prelude::*, px, rgb,
};

use super::super::team_workspace::{TextTooltip, button};
use super::super::{WellsAppView, with_hit_target};
use super::widgets::stop;
use crate::tool_tab::ToolKind;

pub(in crate::ui) static GIT_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../../assets/ui/git.svg").to_vec(),
    ))
});
static ISSUES_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../../assets/ui/issues.svg").to_vec(),
    ))
});

const GREYED: f32 = 0.4;

impl WellsAppView {
    fn git_tool_state(&self) -> (bool, String) {
        match self.git_view_target() {
            Err(err) => (false, err),
            Ok(_) if self.changed_file_count().is_none() => (
                false,
                "Not a git repository (or still reading git status)".to_owned(),
            ),
            Ok(_) => (true, "Git workbench · ⌘⇧G".to_owned()),
        }
    }

    fn render_git_tool(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let (available, tip) = self.git_tool_state();
        let tip: SharedString = tip.into();
        let open = self.git_view_open();
        let badge = self
            .changed_file_count()
            .filter(|n| *n > 0 && available)
            .map(|count| {
                with_hit_target(
                    div()
                        .absolute()
                        .top(px(1.0))
                        .right(px(0.0))
                        .px(px(3.0))
                        .rounded_md()
                        .bg(rgb(chrome.accent_amber))
                        .text_color(rgb(chrome.bg_canvas))
                        .text_size(px(9.0))
                        .child(if count > 99 {
                            "99+".to_owned()
                        } else {
                            count.to_string()
                        }),
                    "top-git-badge",
                )
            });
        stop(button(
            chrome,
            "top-git",
            img(GIT_ICON.clone()).size(px(16.0)),
        ))
        .relative()
        .size(px(28.0))
        .justify_center()
        .when(!available, |b| b.opacity(GREYED))
        .when(open, |b| b.bg(rgb(chrome.bg_active)))
        .children(badge)
        .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
        .on_click(cx.listener(|view, _, window, cx| {
            view.focus_handle.focus(window, cx);
            view.toggle_git_view();
            cx.notify();
        }))
    }

    fn render_jira_tool(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let available = self.jira_available();
        let tip: SharedString = if available {
            "Jira issues · ⌘⇧J".into()
        } else {
            "Jira is not set up: run wells jira login".into()
        };
        stop(button(
            chrome,
            "top-jira",
            img(ISSUES_ICON.clone()).size(px(16.0)),
        ))
        .size(px(28.0))
        .justify_center()
        .when(!available, |b| b.opacity(GREYED))
        .when(self.tool_shown(ToolKind::Jira), |b| {
            b.bg(rgb(chrome.bg_active))
        })
        .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
        .on_click(cx.listener(|view, _, window, cx| {
            view.focus_handle.focus(window, cx);
            view.toggle_tool(ToolKind::Jira, cx);
            cx.notify();
        }))
    }

    /// The top-right Git and Jira buttons shown on every surface.
    pub(in crate::ui) fn render_top_tools(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(self.render_radar_tool(cx))
            .child(self.render_git_tool(cx))
            .child(self.render_jira_tool(cx))
    }
}

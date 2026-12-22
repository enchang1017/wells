use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, relative, rgb,
};

use super::desktop_control::{
    REDACT_CONTENT, REDACT_DEVTOOLS, REDACT_HISTORY, REDACT_ISSUES, redactable,
};
use super::team_workspace::button;
use super::{WellsAppView, with_hit_target, workspace_overlay};
use crate::tool_tab::ToolKind;

const fn redact_kind(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Jira => REDACT_ISSUES,
        ToolKind::DevTools => REDACT_DEVTOOLS,
        ToolKind::History => REDACT_HISTORY,
        ToolKind::Git | ToolKind::Inbox => REDACT_CONTENT,
    }
}

fn fill(el: Stateful<Div>) -> Stateful<Div> {
    el.w_full()
        .h_full()
        .max_w_full()
        .m_0()
        .border_0()
        .rounded_none()
        .shadow_none()
}

impl WellsAppView {
    fn git_tool_team_name(&self) -> Option<String> {
        let team = self.tool_team()?;
        self.sidebar_teams()
            .iter()
            .find(|t| t.id == Some(team))
            .map(|t| t.name.to_owned())
    }

    fn render_inbox_tool(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(self.render_inbox_controls(cx))
            .child(
                div()
                    .id("tool-inbox-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(self.render_inbox_body(cx)),
            )
            .into_any_element()
    }

    fn render_tool_body(&self, kind: ToolKind, cx: &mut Context<Self>) -> AnyElement {
        let body = match kind {
            ToolKind::Git => self
                .render_git_workbench(self.git_tool_team_name(), cx)
                .into_any_element(),
            ToolKind::Jira => fill(self.render_issues(cx)).into_any_element(),
            ToolKind::DevTools => fill(self.render_devtools_page(cx)).into_any_element(),
            ToolKind::History => fill(self.render_history_panel(cx)).into_any_element(),
            ToolKind::Inbox => self.render_inbox_tool(cx),
        };
        redactable(
            div()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(body),
            redact_kind(kind),
            &self.redact_regions,
        )
        .into_any_element()
    }

    fn render_tool_title(&self, kind: ToolKind, selector: &'static str) -> Div {
        let chrome = self.workspace_chrome();
        with_hit_target(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().text_color(rgb(chrome.accent)).child(kind.glyph()))
                .child(kind.label()),
            selector,
        )
    }

    fn render_tool_header(&self, kind: ToolKind, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(chrome.border))
            .child(self.render_tool_title(kind, "tool-popup-title"))
            .child(div().flex_1())
            .child(
                button(chrome, "tool-popup-pin", "Pin as tab")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.pin_tool_popup(cx);
                        cx.notify();
                    })),
            )
            .child(
                button(chrome, "tool-popup-close", "Close · Esc")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.close_tool_popup(cx);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_tool_popup(
        &self,
        kind: ToolKind,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let panel = div()
            .id("tool-popup")
            .debug_selector(|| "tool-popup".to_owned())
            .w(relative(0.92))
            .h(relative(0.88))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_lg()
            .bg(rgb(chrome.bg_elevated))
            .border_1()
            .border_color(rgb(chrome.border))
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(self.render_tool_header(kind, cx))
            .child(self.render_tool_body(kind, cx));
        workspace_overlay("tool-popup-overlay")
            .on_click(cx.listener(|view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.close_tool_popup(cx);
                cx.notify();
            }))
            .child(with_hit_target(panel, "tool-popup"))
    }

    pub(super) fn render_tool_tab(&self, kind: ToolKind, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(rgb(chrome.border))
            .child(self.render_tool_title(kind, "tool-tab-title"))
            .child(div().flex_1())
            .child(
                button(chrome, "tool-tab-unpin", "Unpin").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.unpin_tool_tab(window, cx);
                        cx.notify();
                    },
                )),
            );
        with_hit_target(
            div()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .bg(rgb(chrome.bg_elevated))
                .child(header)
                .child(self.render_tool_body(kind, cx)),
            format!("tool-tab-view-{}", kind.slug()),
        )
    }
}

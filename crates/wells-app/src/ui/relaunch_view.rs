use gpui::{Context, Div, MouseButton, Stateful, prelude::*};

use super::WellsAppView;
use super::relaunch_ui::RestartPrompt;
use super::team_workspace::button;

impl WellsAppView {
    pub(super) fn render_restart_banner(
        &self,
        text: String,
        prompt: RestartPrompt,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let (text, later) = match prompt {
            RestartPrompt::Confirm(reasons) => {
                (format!("{text} Restart now? {}.", reasons.join("; ")), true)
            }
            RestartPrompt::Later => (text, false),
        };
        let row = self.render_top_warning("update-banner", "↑", text).child(
            button(chrome, "update-banner-restart", "Restart now")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.restart_now(cx);
                    cx.notify();
                })),
        );
        if !later {
            return row;
        }
        row.child(
            button(chrome, "update-banner-later", "Later")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.restart_later();
                    cx.notify();
                })),
        )
    }

    pub(super) fn render_restore_report(
        &self,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.render_top_warning("restore-report", "⚠", text).child(
            button(self.workspace_chrome(), "restore-report-dismiss", "Dismiss")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.dismiss_restore_report();
                    cx.notify();
                })),
        )
    }
}

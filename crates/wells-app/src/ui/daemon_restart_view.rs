use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::team_workspace::button;
use super::{WellsAppView, with_hit_target};
use crate::backend::BackendCommand;
use crate::daemon_restart::{
    DaemonRestartCommand, DaemonRestartEvent, RestartCandidate, RestartReport, RestartSelection,
    remap_local_panes,
};

impl WellsAppView {
    pub(super) fn open_daemon_restart(&mut self) {
        if self.daemon_restart.begin() {
            self.backend
                .send(BackendCommand::DaemonRestart(DaemonRestartCommand::Prepare));
        }
    }

    pub(super) fn confirm_daemon_restart(&mut self) {
        if let Some(request) = self.daemon_restart.confirm() {
            self.backend
                .send(BackendCommand::DaemonRestart(DaemonRestartCommand::Run(
                    request,
                )));
        }
    }

    pub(super) fn apply_daemon_restart_event(&mut self, event: DaemonRestartEvent) {
        if let Some(report) = self.daemon_restart.apply(event) {
            self.apply_restart_remap(&report);
        }
    }

    fn apply_restart_remap(&mut self, report: &RestartReport) {
        let changed = remap_local_panes(&mut self.state.layout, &report.remap());
        for pane_id in &changed {
            self.state.live_panes.remove(pane_id);
            if let Some(rt) = self.panes.get_mut(pane_id) {
                rt.pending_attach = None;
            }
        }
        if !changed.is_empty() {
            self.save_layout();
        }
    }

    pub(super) fn render_daemon_version_warning(
        &self,
        warning: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let busy = self.daemon_restart.busy();
        let text = self
            .daemon_restart
            .progress()
            .map(str::to_owned)
            .unwrap_or(warning);
        let label = if busy {
            "Restarting…"
        } else {
            "Restart daemon"
        };
        let row = self.render_top_warning("daemon-version-warning", "⚠", text);
        let action = button(self.workspace_chrome(), "daemon-restart-button", label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if busy {
            return row.child(action.opacity(0.5).cursor_default());
        }
        row.child(action.on_click(cx.listener(|view, _, _, cx| {
            view.open_daemon_restart();
            cx.notify();
        })))
    }

    pub(super) fn render_daemon_restart_result(
        &self,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.render_top_warning("daemon-restart-result", "↻", text)
            .child(
                button(self.workspace_chrome(), "daemon-restart-dismiss", "Dismiss")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.daemon_restart.dismiss_result();
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_daemon_restart_modal(
        &self,
        selection: &RestartSelection,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let intro = if selection.candidates().is_empty() {
            "No sessions are running. Stop the old daemon and start the one bundled with this app?"
        } else {
            "Checked sessions are preserved and come back on the new daemon. Unchecked sessions \
             end."
        };
        div()
            .id("daemon-restart-modal")
            .debug_selector(|| "daemon-restart-modal".to_owned())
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
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Restart daemon"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(intro),
            )
            .children(
                selection
                    .candidates()
                    .iter()
                    .enumerate()
                    .map(|(index, c)| self.render_restart_row(index, c, selection, cx)),
            )
            .child(self.render_restart_actions(cx))
    }

    fn render_restart_row(
        &self,
        index: usize,
        candidate: &RestartCandidate,
        selection: &RestartSelection,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("daemon-restart-row-{index}");
        let id = selector.clone();
        let session_id = candidate.session_id.clone();
        let mark = if selection.is_checked(&candidate.session_id) {
            "☑"
        } else {
            "☐"
        };
        with_hit_target(
            div()
                .id(gpui::SharedString::from(selector.clone()))
                .debug_selector(move || id.clone())
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .hover(move |row| row.bg(rgb(chrome.bg_hover)))
                .text_xs()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.daemon_restart.toggle(&session_id);
                    cx.notify();
                }))
                .children(self.restart_row_cells(candidate, mark)),
            selector,
        )
    }

    fn restart_row_cells(&self, candidate: &RestartCandidate, mark: &'static str) -> [Div; 3] {
        let chrome = self.workspace_chrome();
        [
            div().flex_none().child(mark),
            div()
                .flex_none()
                .text_color(rgb(chrome.text_primary))
                .child(candidate.label.clone()),
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_color(rgb(chrome.text_secondary))
                .child(candidate.note()),
        ]
    }

    fn render_restart_actions(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .justify_end()
            .gap_2()
            .child(
                button(chrome, "daemon-restart-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.daemon_restart.cancel();
                        cx.notify();
                    },
                )),
            )
            .child(
                button(chrome, "daemon-restart-confirm", "Restart").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.confirm_daemon_restart();
                        cx.notify();
                    },
                )),
            )
    }
}

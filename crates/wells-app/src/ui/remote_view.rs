//! Remote link status chips, dropped-input notices and the remote session list (ADR-0033).

use gpui::{
    Context, Div, FontWeight, MouseButton, SharedString, Stateful, div, prelude::*, px, rgb, rgba,
};

use super::team_workspace::TextTooltip;
use super::{ThemePalette, WellsAppView, session_state_badge, with_hit_target};
use crate::layout::PaneId;
use crate::remote::{LinkStatus, MachineScope, SessionKey};

pub(super) fn link_color(chrome: ThemePalette, status: Option<&LinkStatus>) -> u32 {
    match status {
        Some(LinkStatus::Connected) => chrome.accent_emerald,
        Some(LinkStatus::Connecting { .. }) => chrome.accent_amber,
        Some(LinkStatus::Disconnected { .. }) | Some(LinkStatus::Unavailable { .. }) | None => {
            chrome.accent_red
        }
    }
}

pub(super) fn link_dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(7.0))
        .rounded_full()
        .bg(rgb(color))
}

impl WellsAppView {
    /// Status dot and tooltip line for a Space pill bound to `machine`.
    pub(super) fn space_link_hint(&self, machine: Option<&str>) -> Option<(u32, String)> {
        let scope = MachineScope::from_space_machine(machine);
        let alias = scope.alias()?;
        let status = self.remote.status(alias);
        let chrome = self.workspace_chrome();
        let detail = status
            .map(|s| s.detail(alias))
            .unwrap_or_else(|| format!("{alias}: Connecting…"));
        Some((link_color(chrome, status), detail))
    }

    /// Overlay shown on remote panes (link chip) and on any pane whose input was dropped.
    pub(super) fn render_pane_link_overlay(&self, pane_id: PaneId) -> Option<Stateful<Div>> {
        let chrome = self.workspace_chrome();
        let scope = self.pane_scope(pane_id);
        let notice = self.input_notice_for(pane_id).map(|n| n.message.clone());
        let chip = scope.alias().map(|alias| {
            let status = self.remote.status(alias);
            let label = status
                .map(LinkStatus::label)
                .unwrap_or_else(|| "Connecting…".to_owned());
            (
                alias.to_owned(),
                label,
                status.and_then(|s| s.last_error().map(str::to_owned)),
                link_color(chrome, status),
            )
        });
        if chip.is_none() && notice.is_none() {
            return None;
        }
        let selector = format!("pane-link-{}", pane_id.0);
        let overlay = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .absolute()
            .top(px(6.0))
            .right(px(10.0))
            .max_w(px(420.0))
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .when_some(chip, |col, (alias, label, error, color)| {
                col.child(link_chip(chrome, &alias, &label, error, color))
            })
            .when_some(notice, |col, message| {
                col.child(notice_box(chrome, message))
            });
        Some(with_hit_target(overlay, selector))
    }

    /// Sidebar list of the active remote Space's machine sessions.
    pub(super) fn render_remote_sessions(&self, alias: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let status = self.remote.status(alias);
        let sessions = self.state.remote_sessions.sessions(alias);
        let header = div()
            .px_2()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(rgb(chrome.text_secondary))
            .child(link_dot(link_color(chrome, status)))
            .child(
                status
                    .map(|s| s.detail(alias))
                    .unwrap_or_else(|| format!("{alias}: Connecting…")),
            );
        let rows = sessions.iter().map(|session| {
            let key = SessionKey::remote(alias, session.id.as_str());
            self.render_remote_session_row(chrome, key, session, cx)
        });
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(rows)
            .when(sessions.is_empty(), |list| {
                list.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child("No sessions on this machine. Press ⌘T to open a shell."),
                )
            })
    }

    fn render_remote_session_row(
        &self,
        chrome: ThemePalette,
        key: SessionKey,
        session: &wells_protocol::SessionInfo,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("remote-session-{}", key.qualified());
        let (state_label, state_color) = session_state_badge(session);
        let title = session
            .name
            .clone()
            .or_else(|| session.address.clone())
            .unwrap_or_else(|| key.id.clone());
        let tooltip: SharedString = format!("{} · {}", key.qualified(), session.cwd).into();
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(chrome.bg_hover)))
            .tooltip(move |_, cx| cx.new(|_| TextTooltip(tooltip.clone())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.open_remote_session(key.clone());
                cx.notify();
            }))
            .child(row_title(chrome, title))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(state_color))
                    .child(state_label),
            );
        with_hit_target(row, selector)
    }

    /// Focuses the pane showing `key`, or mounts it in the focused pane or a new tab.
    pub(super) fn open_remote_session(&mut self, key: SessionKey) {
        self.show_terminal();
        if let Some(pane_id) = self.state.layout.find_pane_by_key(&key) {
            self.state.layout.focus_pane(pane_id);
            self.save_layout();
            self.sync_pane_attachments();
            return;
        }
        if self.state.layout.active_space().scope() != key.scope {
            let target = self
                .state
                .layout
                .spaces
                .iter()
                .position(|space| space.scope() == key.scope);
            let Some(index) = target else {
                self.state.status_banner = Some(format!(
                    "Open a Space on {} to view {}.",
                    key.scope,
                    key.qualified()
                ));
                return;
            };
            self.state.layout.select_space(index);
        }
        let focused = self.state.layout.focused_pane_id();
        let pane_id = if self.state.layout.session_for_pane(focused).is_none()
            && !self.spawning_panes.contains(&focused)
        {
            focused
        } else {
            self.state.layout.new_tab(None).1
        };
        self.panes.entry(pane_id).or_default();
        self.assign_and_attach_key(pane_id, key);
    }
}

fn link_chip(
    chrome: ThemePalette,
    alias: &str,
    label: &str,
    error: Option<String>,
    color: u32,
) -> Div {
    let connected = color == chrome.accent_emerald;
    div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(1.0))
        .rounded_full()
        .bg(rgba((chrome.bg_elevated << 8) | 0xE6))
        .border_1()
        .border_color(rgb(color))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(chrome.text_secondary))
        .child(link_dot(color))
        .child(format!("⇄ {alias} · {label}"))
        .when(!connected, |chip| {
            chip.when_some(error, |chip, error| {
                chip.child(
                    div()
                        .max_w(px(220.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(rgb(chrome.text_muted))
                        .child(error),
                )
            })
        })
}

fn notice_box(chrome: ThemePalette, message: String) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(chrome.bg_elevated))
        .border_1()
        .border_color(rgb(chrome.accent_red))
        .text_xs()
        .text_color(rgb(chrome.text_primary))
        .child(message)
}

fn row_title(chrome: ThemePalette, title: String) -> Div {
    div()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_sm()
        .text_color(rgb(chrome.text_primary))
        .child(title)
}

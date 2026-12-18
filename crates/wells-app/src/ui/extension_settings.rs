//! Settings › Workspace › Extensions: review requested permissions, approve, revoke and
//! restart sandboxed extensions (F48, ADR-0035).

use std::collections::BTreeSet;

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, rgb};
use wells_core::extensions::{ExtensionHost, ExtensionStatus, ExtensionView, short_hash};

use super::WellsAppView;
use super::team_workspace::button;

type HostEdit = fn(&mut ExtensionHost, &str) -> Result<String, String>;

fn approve(host: &mut ExtensionHost, name: &str) -> Result<String, String> {
    host.approve(name, &BTreeSet::new())
        .map(|record| format!("Approved {name} ({})", short_hash(&record.hash)))
}

fn revoke(host: &mut ExtensionHost, name: &str) -> Result<String, String> {
    host.revoke(name)
        .map(|_| format!("Revoked {name}; it was stopped"))
}

fn restart(host: &mut ExtensionHost, name: &str) -> Result<String, String> {
    host.restart(name);
    Ok(format!("Restarting {name}"))
}

impl WellsAppView {
    pub(super) fn render_extension_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.theme();
        let folder = self.extensions.folder.as_ref().map_or_else(
            || "no extensions folder".to_owned(),
            |d| d.display().to_string(),
        );
        let mut section = div()
            .id("settings-extensions")
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(format!("Extensions — {folder}")),
            );
        if self.extensions.views.is_empty() {
            section = section.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child("No extensions installed. Nothing runs until you approve it."),
            );
        }
        for view in &self.extensions.views {
            section = section.child(self.render_extension_row(view, cx));
        }
        section.when_some(self.extensions.notice.clone(), |section, notice| {
            section.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.accent_amber))
                    .child(notice),
            )
        })
    }

    fn render_extension_row(&self, view: &ExtensionView, cx: &mut Context<Self>) -> Div {
        let palette = self.theme();
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .child(format!("{} — {}", view.name, view.status.label())),
            );
        if let Some(detail) = &view.detail {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.accent_amber))
                    .child(detail.clone()),
            );
        }
        if let Some(requested) = &view.requested {
            let label = if view.status.is_approved() {
                "Granted"
            } else {
                "Requests"
            };
            let permissions = view.granted.as_ref().unwrap_or(requested);
            for line in permissions.describe() {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette.text_muted))
                        .child(format!("{label} {line}")),
                );
            }
        }
        row.child(self.render_extension_buttons(view, cx))
    }

    fn render_extension_buttons(&self, view: &ExtensionView, cx: &mut Context<Self>) -> Div {
        let mut buttons = div().flex().flex_wrap().gap_1();
        let valid = view.manifest.is_some();
        if valid && !view.status.is_approved() {
            buttons = buttons.child(self.extension_button(
                "approve",
                "Approve & run",
                &view.name,
                approve,
                cx,
            ));
        }
        if view.status.is_approved() {
            buttons =
                buttons.child(self.extension_button("revoke", "Revoke", &view.name, revoke, cx));
        }
        if view.status == ExtensionStatus::Failed {
            buttons =
                buttons.child(self.extension_button("restart", "Restart", &view.name, restart, cx));
        }
        buttons
    }

    fn extension_button(
        &self,
        kind: &str,
        label: &'static str,
        name: &str,
        edit: HostEdit,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let name = name.to_owned();
        button(
            self.workspace_chrome(),
            format!("settings-ext-{kind}-{name}"),
            label,
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |view, _, _, cx| {
            let result = view.with_extension_host(|host| edit(host, &name));
            view.state.status_banner = Some(match result {
                Ok(message) => message,
                Err(err) => format!("Extension {name}: {err}"),
            });
            cx.notify();
        }))
    }
}

//! Settings › Extensions: review requested permissions, approve, revoke and
//! restart sandboxed extensions (F48, ADR-0035).

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, FontWeight, Stateful, div, prelude::*, px, rgb};
use wells_core::extensions::{ExtensionHost, ExtensionStatus, ExtensionView, short_hash};

use super::WellsAppView;
use super::settings::widgets::{
    action, copy_button, detail_row, group, info_line, row, short_path, status_text,
};
use crate::theme::ThemePalette;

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
        let p = self.theme();
        let folder = self.extensions.folder.as_ref();
        let location = vec![
            detail_row(
                p,
                "Folder",
                folder.map_or_else(|| "Not configured".to_owned(), |dir| short_path(dir)),
                folder.map(|dir| {
                    copy_button(p, "settings-ext-copy-folder", dir.display().to_string(), cx)
                }),
            )
            .into_any_element(),
        ];
        let mut installed: Vec<AnyElement> = self
            .extensions
            .views
            .iter()
            .map(|view| self.render_extension_row(p, view, cx).into_any_element())
            .collect();
        if installed.is_empty() {
            installed.push(
                row(
                    p,
                    "No extensions installed",
                    "Put an extension in the folder below. Nothing runs until you approve it.",
                    div(),
                )
                .into_any_element(),
            );
        }
        div()
            .id("settings-extensions")
            .flex()
            .flex_col()
            .gap_5()
            .when_some(self.extensions.notice.clone(), |page, text| {
                page.child(info_line(p, "settings-ext-notice", p.text_secondary, text))
            })
            .child(group(p, "Installed", installed))
            .child(group(p, "Location", location))
    }

    fn render_extension_row(
        &self,
        p: ThemePalette,
        view: &ExtensionView,
        cx: &mut Context<Self>,
    ) -> Div {
        let status_color = if view.status.is_approved() {
            p.accent_emerald
        } else if view.status == ExtensionStatus::Failed {
            p.accent_red
        } else {
            p.text_muted
        };
        let mut details = div().flex().flex_col().gap(px(2.0)).child(
            div()
                .text_xs()
                .text_color(rgb(status_color))
                .child(view.status.label()),
        );
        if let Some(detail) = &view.detail {
            details = details.child(status_text(p.accent_amber, detail.clone()));
        }
        if let Some(requested) = &view.requested {
            let label = if view.status.is_approved() {
                "Granted"
            } else {
                "Requests"
            };
            let permissions = view.granted.as_ref().unwrap_or(requested);
            for line in permissions.describe() {
                details = details.child(status_text(p.text_muted, format!("{label} {line}")));
            }
        }
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(view.name.clone()),
                    )
                    .child(details),
            )
            .child(self.render_extension_buttons(view, cx))
    }

    fn render_extension_buttons(&self, view: &ExtensionView, cx: &mut Context<Self>) -> Div {
        let mut buttons = div().flex_none().flex().gap_1();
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
        action(self.theme(), format!("settings-ext-{kind}-{name}"), label).on_click(cx.listener(
            move |view, _, _, cx| {
                let result = view.with_extension_host(|host| edit(host, &name));
                view.state.status_banner = Some(match result {
                    Ok(message) => message,
                    Err(err) => format!("Extension {name}: {err}"),
                });
                cx.notify();
            },
        ))
    }
}

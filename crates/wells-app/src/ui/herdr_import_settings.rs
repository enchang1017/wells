//! Rendering for Settings › Workspace › Import from Herdr (F51, ADR-0045).

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, px, rgb};
use wells_core::migrate::{Group, ItemStatus, Plan};

use super::WellsAppView;
use super::herdr_import::ImportConfirm;
use super::team_workspace::button;

const ITEMS_SHOWN_PER_GROUP: usize = 6;

impl WellsAppView {
    pub(super) fn render_herdr_import_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.theme();
        let ui = &self.herdr_import;
        let mut section = div()
            .id("settings-herdr-import")
            .flex()
            .flex_col()
            .gap_1()
            .child(self.render_herdr_toggle(cx));
        if !ui.open {
            return section;
        }
        section = match &ui.plan {
            None => section.child(muted(palette.text_muted, "Reading Herdr…")),
            Some(plan) => section
                .children(
                    plan.notes
                        .iter()
                        .map(|note| muted(palette.text_muted, note.clone())),
                )
                .children(
                    Group::ALL
                        .into_iter()
                        .map(|group| self.render_herdr_group(plan, group, cx)),
                )
                .child(self.render_herdr_buttons(plan, cx)),
        };
        if let Some(confirm) = ui.confirm {
            section = section.child(self.render_herdr_confirm(confirm, cx));
        }
        section.when_some(ui.notice.clone(), |section, notice| {
            section.child(
                div()
                    .id("settings-herdr-notice")
                    .debug_selector(|| "settings-herdr-notice".to_owned())
                    .text_xs()
                    .text_color(rgb(palette.accent_amber))
                    .child(notice),
            )
        })
    }

    fn render_herdr_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let marker = if self.herdr_import.open { "▾" } else { "▸" };
        button(
            self.workspace_chrome(),
            "settings-herdr-open",
            format!("{marker} Import from Herdr…"),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|view, _, _, cx| {
            if view.herdr_import.open {
                view.herdr_import.open = false;
                cx.notify();
            } else {
                view.open_herdr_import(cx);
            }
        }))
    }

    fn render_herdr_group(&self, plan: &Plan, group: Group, cx: &mut Context<Self>) -> Div {
        let palette = self.theme();
        let items = plan.items_in(group);
        let selected = self.herdr_import.groups.contains(&group);
        let counts: Vec<String> = ItemStatus::ALL
            .into_iter()
            .map(|status| {
                let n = items.iter().filter(|item| item.status == status).count();
                format!("{n} {}", status.label())
            })
            .collect();
        let check = if selected { "✓" } else { "○" };
        let header = button(
            self.workspace_chrome(),
            format!("settings-herdr-group-{}", group.id()),
            format!("{check} {} — {}", group.label(), counts.join(" · ")),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |view, _, _, cx| {
            view.toggle_herdr_group(group);
            cx.notify();
        }));
        let mut column = div().flex().flex_col().min_w(px(0.0)).child(header);
        for item in items.iter().take(ITEMS_SHOWN_PER_GROUP) {
            column = column.child(muted(
                palette.text_muted,
                format!(
                    "    {} · {} — {}",
                    item.status.label(),
                    item.key,
                    item.reason
                ),
            ));
        }
        if items.len() > ITEMS_SHOWN_PER_GROUP {
            column = column.child(muted(
                palette.text_muted,
                format!(
                    "    …and {} more (`wells migrate herdr` lists them all)",
                    items.len() - ITEMS_SHOWN_PER_GROUP
                ),
            ));
        }
        column
    }

    fn render_herdr_buttons(&self, plan: &Plan, cx: &mut Context<Self>) -> Div {
        let ui = &self.herdr_import;
        let ready = plan.applicable(&ui.groups, ui.overwrite);
        let chrome = self.workspace_chrome();
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .min_w(px(0.0))
            .child(self.render_herdr_overwrite(cx))
            .child(
                button(chrome, "settings-herdr-refresh", "Refresh")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_herdr_plan(cx))),
            )
            .child(
                button(
                    chrome,
                    "settings-herdr-apply",
                    format!("Import {ready} item(s)…"),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.request_herdr_confirm(ImportConfirm::Apply);
                    cx.notify();
                })),
            );
        if ui.undo_available {
            row = row.child(
                button(chrome, "settings-herdr-undo", "Undo last import…")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.request_herdr_confirm(ImportConfirm::Rollback);
                        cx.notify();
                    })),
            );
        }
        row
    }

    fn render_herdr_overwrite(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = format!(
            "{} Overwrite conflicts (keeps the old copies for Undo)",
            if self.herdr_import.overwrite {
                "✓"
            } else {
                "○"
            }
        );
        button(self.workspace_chrome(), "settings-herdr-overwrite", label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.herdr_import.overwrite = !view.herdr_import.overwrite;
                view.herdr_import.confirm = None;
                cx.notify();
            }))
    }

    fn render_herdr_confirm(&self, confirm: ImportConfirm, cx: &mut Context<Self>) -> Div {
        let palette = self.theme();
        let chrome = self.workspace_chrome();
        let question = match confirm {
            ImportConfirm::Apply => {
                let ready = self.herdr_import.plan.as_ref().map_or(0, |plan| {
                    plan.applicable(&self.herdr_import.groups, self.herdr_import.overwrite)
                });
                format!("Import {ready} item(s) into Wells? Herdr itself is not changed.")
            }
            ImportConfirm::Rollback => {
                "Undo the last Herdr import? Files you changed since then are kept.".to_owned()
            }
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(muted(palette.accent_amber, question))
            .child(
                button(chrome, "settings-herdr-confirm", "Confirm")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| view.confirm_herdr_import(cx))),
            )
            .child(
                button(chrome, "settings-herdr-cancel", "Cancel")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.herdr_import.confirm = None;
                        cx.notify();
                    })),
            )
    }
}

fn muted(color: u32, text: impl Into<gpui::SharedString>) -> Div {
    div().text_xs().text_color(rgb(color)).child(text.into())
}

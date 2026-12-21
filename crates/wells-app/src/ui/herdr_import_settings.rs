//! Rendering for Settings › Import › Herdr (F51, ADR-0045).

use gpui::{AnyElement, Context, Div, Stateful, div, prelude::*, px};
use wells_core::migrate::{Group, ItemStatus, Plan};

use super::WellsAppView;
use super::herdr_import::ImportConfirm;
use super::settings::widgets::{
    action, group, info_line, primary, row, stacked_row, status_text, switch,
};
use crate::theme::ThemePalette;

const ITEMS_SHOWN_PER_GROUP: usize = 6;

impl WellsAppView {
    pub(super) fn render_herdr_import_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.theme();
        let ui = &self.herdr_import;
        let mut rows = vec![self.render_herdr_open_row(p, cx)];
        if ui.open {
            match &ui.plan {
                None => rows.push(
                    row(
                        p,
                        "Reading Herdr…",
                        "Looking for Herdr's config and spaces.",
                        div(),
                    )
                    .into_any_element(),
                ),
                Some(plan) => rows.extend(self.render_herdr_plan_rows(p, plan, cx)),
            }
        }
        div()
            .id("settings-herdr-import")
            .flex()
            .flex_col()
            .gap_2()
            .child(group(p, "Herdr", rows))
            .when_some(ui.notice.clone(), |section, text| {
                section.child(info_line(
                    p,
                    "settings-herdr-notice",
                    p.text_secondary,
                    text,
                ))
            })
    }

    fn render_herdr_open_row(&self, p: ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let open = self.herdr_import.open;
        let button = action(
            p,
            "settings-herdr-open",
            if open { "Hide" } else { "Scan Herdr…" },
        )
        .on_click(cx.listener(|view, _, _, cx| {
            if view.herdr_import.open {
                view.herdr_import.open = false;
                cx.notify();
            } else {
                view.open_herdr_import(cx);
            }
        }));
        row(
            p,
            "Import from Herdr",
            "Copy Herdr's spaces, templates, settings and shortcuts. Herdr is not changed.",
            button,
        )
        .into_any_element()
    }

    fn render_herdr_plan_rows(
        &self,
        p: ThemePalette,
        plan: &Plan,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        if !plan.notes.is_empty() {
            let mut notes = div().flex().flex_col().gap_1();
            for note in &plan.notes {
                notes = notes.child(status_text(p.text_muted, note.clone()));
            }
            rows.push(div().px_4().py_2().child(notes).into_any_element());
        }
        for group in Group::ALL {
            rows.push(self.render_herdr_group(p, plan, group, cx));
        }
        rows.push(self.render_herdr_overwrite(p, cx));
        rows.push(self.render_herdr_buttons(p, plan, cx));
        if let Some(confirm) = self.herdr_import.confirm {
            rows.push(self.render_herdr_confirm(p, confirm, cx));
        }
        rows
    }

    fn render_herdr_group(
        &self,
        p: ThemePalette,
        plan: &Plan,
        group: Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items = plan.items_in(group);
        let selected = self.herdr_import.groups.contains(&group);
        let counts: Vec<String> = ItemStatus::ALL
            .into_iter()
            .map(|status| {
                let n = items.iter().filter(|item| item.status == status).count();
                format!("{n} {}", status.label())
            })
            .collect();
        let toggle = switch(p, format!("settings-herdr-group-{}", group.id()), selected).on_click(
            cx.listener(move |view, _, _, cx| {
                view.toggle_herdr_group(group);
                cx.notify();
            }),
        );
        let mut list = div().flex().flex_col().gap(px(2.0));
        for item in items.iter().take(ITEMS_SHOWN_PER_GROUP) {
            list = list.child(status_text(
                p.text_muted,
                format!("{} · {} — {}", item.status.label(), item.key, item.reason),
            ));
        }
        if items.len() > ITEMS_SHOWN_PER_GROUP {
            list = list.child(status_text(
                p.text_muted,
                format!(
                    "…and {} more (`wells migrate herdr` lists them all)",
                    items.len() - ITEMS_SHOWN_PER_GROUP
                ),
            ));
        }
        div()
            .flex()
            .flex_col()
            .child(row(p, group.label(), counts.join(" · "), toggle))
            .when(!items.is_empty(), |cell| {
                cell.child(div().px_4().pb_3().mt(px(-6.0)).child(list))
            })
            .into_any_element()
    }

    fn render_herdr_overwrite(&self, p: ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let toggle = switch(p, "settings-herdr-overwrite", self.herdr_import.overwrite).on_click(
            cx.listener(|view, _, _, cx| {
                view.herdr_import.overwrite = !view.herdr_import.overwrite;
                view.herdr_import.confirm = None;
                cx.notify();
            }),
        );
        row(
            p,
            "Overwrite conflicts",
            "Replace Wells items with the same name. Old copies are kept for Undo.",
            toggle,
        )
        .into_any_element()
    }

    fn render_herdr_buttons(
        &self,
        p: ThemePalette,
        plan: &Plan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = &self.herdr_import;
        let ready = plan.applicable(&ui.groups, ui.overwrite);
        let buttons = div()
            .flex()
            .gap_1()
            .child(
                action(p, "settings-herdr-refresh", "Refresh")
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_herdr_plan(cx))),
            )
            .when(ui.undo_available, |row| {
                row.child(
                    action(p, "settings-herdr-undo", "Undo last…").on_click(cx.listener(
                        |view, _, _, cx| {
                            view.request_herdr_confirm(ImportConfirm::Rollback);
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                primary(p, "settings-herdr-apply", format!("Import {ready}…")).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.request_herdr_confirm(ImportConfirm::Apply);
                        cx.notify();
                    }),
                ),
            );
        row(
            p,
            "Import",
            format!("{ready} item(s) ready from the selected groups."),
            buttons,
        )
        .into_any_element()
    }

    fn render_herdr_confirm(
        &self,
        p: ThemePalette,
        confirm: ImportConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let buttons = div()
            .flex()
            .gap_1()
            .child(
                action(p, "settings-herdr-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.herdr_import.confirm = None;
                        cx.notify();
                    },
                )),
            )
            .child(
                primary(p, "settings-herdr-confirm", "Confirm")
                    .on_click(cx.listener(|view, _, _, cx| view.confirm_herdr_import(cx))),
            );
        stacked_row(p, "Confirm", question, buttons)
            .bg(gpui::rgb(p.bg_active))
            .into_any_element()
    }
}

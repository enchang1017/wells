//! Settings › Layouts (F47, ADR-0034).

use gpui::{AnyElement, Context, Div, Stateful, div, prelude::*};

use super::WellsAppView;
use super::settings::widgets::{
    action, copy_button, detail_row, group, notice, row, segment, short_path, stacked_row, switch,
};
use crate::layout_profiles::{DockSlot, LayoutChange, LayoutProfiles, PANEL_RADAR, ProfileSummary};
use crate::theme::ThemePalette;

type LayoutEdit = fn(&mut LayoutProfiles) -> Result<LayoutChange, String>;

fn summary_label(summary: &ProfileSummary) -> String {
    if summary.problem.is_some() {
        format!("{} ⚠", summary.name)
    } else {
        summary.name.clone()
    }
}

impl WellsAppView {
    pub(super) fn render_layout_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.theme();
        let mut page = div().id("settings-layout").flex().flex_col().gap_5();
        if let Some(warning) = self.layouts.warning() {
            page = page.child(notice(
                p,
                "settings-layout-warning",
                p.accent_amber,
                warning,
                None,
            ));
        }
        page.child(self.render_layout_profile_group(p, cx))
            .child(group(p, "Panels", self.render_layout_panel_rows(p, cx)))
            .child(self.render_layout_details(p, cx))
    }

    fn render_layout_profile_group(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let profiles = &self.layouts.profiles;
        let kind = if profiles.is_builtin_active() {
            "built-in"
        } else {
            "custom"
        };
        group(
            p,
            "Layout",
            vec![
                stacked_row(
                    p,
                    "Active layout",
                    format!(
                        "{} ({kind}). Pick another to switch instantly.",
                        profiles.active_name()
                    ),
                    self.render_layout_choices(p, cx),
                )
                .into_any_element(),
                row(
                    p,
                    "Manage",
                    "Copy, restore or remove the active layout, or re-read the files.",
                    self.render_layout_buttons(cx),
                )
                .into_any_element(),
            ],
        )
    }

    fn render_layout_choices(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().flex_wrap().gap_1();
        for (index, summary) in self.layouts.profiles.summaries().into_iter().enumerate() {
            let name = summary.name.clone();
            let usable = summary.problem.is_none();
            let mut choice = segment(
                p,
                format!("settings-layout-choice-{index}"),
                summary_label(&summary),
                summary.active,
            );
            if usable {
                choice = choice.on_click(cx.listener(move |view, _, _, cx| {
                    let result = view.layouts.profiles.switch(Some(&name));
                    view.apply_layout_result(result);
                    cx.notify();
                }));
            }
            row = row.child(choice);
        }
        row
    }

    fn layout_button(
        &self,
        id: &'static str,
        label: &'static str,
        edit: LayoutEdit,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        action(self.theme(), id, label).on_click(cx.listener(move |view, _, _, cx| {
            let result = edit(&mut view.layouts.profiles);
            view.apply_layout_result(result);
            cx.notify();
        }))
    }

    fn render_layout_buttons(&self, cx: &mut Context<Self>) -> Div {
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(self.layout_button(
                "settings-layout-duplicate",
                "Duplicate",
                |p| p.duplicate(None),
                cx,
            ))
            .child(self.layout_button("settings-layout-reset", "Reset", LayoutProfiles::reset, cx));
        if !self.layouts.profiles.is_builtin_active() {
            row = row.child(self.layout_button(
                "settings-layout-delete",
                "Delete",
                |p| {
                    let name = p.active_name().to_owned();
                    p.delete(&name)
                },
                cx,
            ));
        }
        row.child(
            action(self.theme(), "settings-layout-reload", "Reload").on_click(cx.listener(
                |view, _, _, cx| {
                    view.reload_layout_profiles();
                    cx.notify();
                },
            )),
        )
    }

    fn render_layout_panel_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let docks = &self.layouts.profiles.active().docks;
        let mut rows = Vec::new();
        for spec in self.layouts.profiles.registry().all() {
            if spec.id == PANEL_RADAR {
                continue;
            }
            let placed = docks.dock_of(&spec.id);
            let description = match placed {
                Some(slot) => format!("Shown in the {} dock.", slot.id()),
                None => "Hidden in this layout.".to_owned(),
            };
            let panel = spec.id.clone();
            let toggle = switch(
                p,
                format!("settings-layout-panel-{}", spec.id),
                placed.is_some(),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                let result = view.layouts.profiles.toggle_panel(&panel, None);
                view.apply_layout_result(result);
                cx.notify();
            }));
            rows.push(row(p, spec.title.clone(), description, toggle).into_any_element());
        }
        rows
    }

    fn render_layout_details(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let active = self.layouts.profiles.active();
        let sizes = DockSlot::ALL
            .iter()
            .map(|slot| format!("{} {:.0}", slot.id(), active.docks.get(*slot).size))
            .collect::<Vec<_>>()
            .join(" · ");
        let folder = self.layouts.profiles.dir().map(|dir| short_path(&dir));
        let copy = self.layouts.profiles.dir().map(|dir| {
            copy_button(
                p,
                "settings-layout-copy-folder",
                dir.display().to_string(),
                cx,
            )
        });
        group(
            p,
            "Details",
            vec![
                detail_row(p, "Dock sizes (px)", sizes, None).into_any_element(),
                detail_row(
                    p,
                    "Layouts folder",
                    folder.unwrap_or_else(|| "Not configured".to_owned()),
                    copy,
                )
                .into_any_element(),
                detail_row(p, "Resize", "Drag a dock edge in the workspace.", None)
                    .into_any_element(),
            ],
        )
    }
}

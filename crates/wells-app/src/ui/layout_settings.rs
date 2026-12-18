//! Settings › Workspace › Layout section (F47, ADR-0034).

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, rgb};

use super::WellsAppView;
use super::team_workspace::button;
use crate::layout_profiles::{DockSlot, LayoutChange, LayoutProfiles, ProfileSummary};

type LayoutEdit = fn(&mut LayoutProfiles) -> Result<LayoutChange, String>;

fn summary_label(summary: &ProfileSummary) -> String {
    let marker = if summary.active { "●" } else { "○" };
    let kind = if summary.builtin { " · built-in" } else { "" };
    let problem = if summary.problem.is_some() {
        " ⚠"
    } else {
        ""
    };
    format!("{marker} {}{kind}{problem}", summary.name)
}

impl WellsAppView {
    pub(super) fn render_layout_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.theme();
        let profiles = &self.layouts.profiles;
        let active = profiles.active();
        let sizes = DockSlot::ALL
            .iter()
            .map(|slot| format!("{} {:.0}px", slot.id(), active.docks.get(*slot).size))
            .collect::<Vec<_>>()
            .join(" · ");
        let folder = profiles.dir().map_or_else(
            || "no layouts folder".to_owned(),
            |dir| dir.display().to_string(),
        );
        div()
            .id("settings-layout")
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(format!("Layout — {}", active.name)),
            )
            .child(self.render_layout_choices(cx))
            .child(self.render_layout_buttons(cx))
            .child(self.render_layout_panel_toggles(cx))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(format!("{sizes} — drag a dock edge to resize · {folder}")),
            )
            .when_some(self.layouts.warning(), |section, warning| {
                section.child(
                    div()
                        .id("settings-layout-warning")
                        .debug_selector(|| "settings-layout-warning".to_owned())
                        .text_xs()
                        .text_color(rgb(palette.accent_amber))
                        .child(warning),
                )
            })
    }

    fn render_layout_choices(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div().flex().flex_wrap().gap_1();
        for (index, summary) in self.layouts.profiles.summaries().into_iter().enumerate() {
            let name = summary.name.clone();
            let usable = summary.problem.is_none();
            let mut choice = button(
                chrome,
                format!("settings-layout-choice-{index}"),
                summary_label(&summary),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if summary.active {
                choice = choice.bg(rgb(chrome.bg_active));
            }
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
        button(self.workspace_chrome(), id, label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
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
            button(
                self.workspace_chrome(),
                "settings-layout-reload",
                "Reload files",
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.reload_layout_profiles();
                cx.notify();
            })),
        )
    }

    fn render_layout_panel_toggles(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let docks = &self.layouts.profiles.active().docks;
        let mut row = div().flex().flex_wrap().gap_1();
        for spec in self.layouts.profiles.registry().all() {
            let placed = docks.dock_of(&spec.id);
            let label = match placed {
                Some(slot) => format!("✓ {} ({})", spec.title, slot.id()),
                None => format!("○ {}", spec.title),
            };
            let panel = spec.id.clone();
            row = row.child(
                button(chrome, format!("settings-layout-panel-{}", spec.id), label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let result = view.layouts.profiles.toggle_panel(&panel, None);
                        view.apply_layout_result(result);
                        cx.notify();
                    })),
            );
        }
        row
    }
}

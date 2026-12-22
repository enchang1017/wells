use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, MouseButton, Stateful, div, prelude::*};
use wells_core::BINARY_VERSION;
use wells_core::skills::{
    Scope, SkillNotice, SkillsConfig, TargetId, TargetStatus, WELLS_SKILL_NAME, WellsTargetState,
    skill_notice, targets_with, wells_states_in_plan,
};

use super::SkillsFilter;
use super::jobs::{sync_message, sync_request};
use crate::theme::ThemePalette;
use crate::ui::WellsAppView;
use crate::ui::settings::widgets::{action, detail_row, primary};
use crate::ui::team_workspace::button;

impl WellsAppView {
    pub(in crate::ui) fn wells_skill_states(&self) -> Vec<WellsTargetState> {
        self.skills.snapshot.as_ref().map_or_else(Vec::new, |snap| {
            wells_states_in_plan(&snap.plan, &snap.loaded.config)
        })
    }

    pub(in crate::ui) fn skills_upgrade_notice(&self) -> Option<SkillNotice> {
        let snap = self.skills.snapshot.as_ref()?;
        let dismissed = snap
            .loaded
            .config
            .skills_notice_dismissed_version
            .as_deref();
        skill_notice(&self.wells_skill_states(), dismissed, BINARY_VERSION)
    }

    fn sync_wells_skill(
        &mut self,
        targets: Vec<TargetId>,
        force: bool,
        verb: &'static str,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        self.run_skills_job(
            Box::new(move |env, _| {
                let mut request = sync_request(None, false);
                request.filter.only = BTreeSet::from([WELLS_SKILL_NAME.to_owned()]);
                request.filter.targets = targets.into_iter().collect();
                request.filter.scopes = BTreeSet::from([Scope::Builtin]);
                request.force = force;
                let outcome = wells_core::skills::run_sync(env, &request)?;
                let failures = outcome.report.map_or(0, |r| r.failures().count());
                Ok(format!(
                    "{verb} the Wells skill. {}",
                    sync_message(&outcome.plan, failures)
                ))
            }),
            cx,
        );
    }

    pub(in crate::ui) fn apply_wells_skill_update(&mut self, cx: &mut Context<Self>) {
        let outdated = targets_with(&self.wells_skill_states(), TargetStatus::Outdated);
        self.sync_wells_skill(outdated, false, "Updated", cx);
    }

    pub(in crate::ui) fn install_wells_skill_everywhere(&mut self, cx: &mut Context<Self>) {
        let states = self.wells_skill_states();
        let wanted: Vec<TargetId> = [TargetStatus::Missing, TargetStatus::Outdated]
            .into_iter()
            .flat_map(|status| targets_with(&states, status))
            .collect();
        self.sync_wells_skill(wanted, false, "Installed", cx);
    }

    pub(in crate::ui) fn replace_edited_wells_skill(&mut self, cx: &mut Context<Self>) {
        self.skills.confirm_replace = false;
        let edited = targets_with(&self.wells_skill_states(), TargetStatus::Edited);
        self.sync_wells_skill(edited, true, "Backed up and replaced", cx);
    }

    pub(in crate::ui) fn review_wells_skill(&mut self, cx: &mut Context<Self>) {
        self.skills.filter = SkillsFilter::All;
        self.skills.selected = Some((Scope::Builtin, WELLS_SKILL_NAME.to_owned()));
        self.open_skills_settings(cx);
    }

    pub(in crate::ui) fn dismiss_wells_skill_notice(&mut self, cx: &mut Context<Self>) {
        self.edit_skills_config(
            SkillsConfig::with_notice_dismissed,
            BINARY_VERSION.to_owned(),
            format!("The Wells skill banner stays hidden until the next Wells version after {BINARY_VERSION}."),
            cx,
        );
    }

    pub(in crate::ui) fn render_skills_update_banner(
        &self,
        notice: SkillNotice,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let row = self.render_top_warning("skills-update-banner", "↻", notice.text());
        let update = if self.skills.busy {
            "Updating…"
        } else {
            "Update"
        };
        row.child(
            button(chrome, "skills-update-banner-apply", update)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| view.apply_wells_skill_update(cx))),
        )
        .child(
            button(chrome, "skills-update-banner-review", "Review")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| view.review_wells_skill(cx))),
        )
        .child(
            button(chrome, "skills-update-banner-later", "Later")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| view.dismiss_wells_skill_notice(cx))),
        )
    }

    pub(super) fn render_wells_install_rows(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let states = self.wells_skill_states();
        let pending = targets_with(&states, TargetStatus::Missing).len()
            + targets_with(&states, TargetStatus::Outdated).len();
        let edited = targets_with(&states, TargetStatus::Edited);
        let mut rows = vec![self.install_all_row(p, pending, cx).into_any_element()];
        if !edited.is_empty() {
            rows.push(self.replace_row(p, &edited, cx).into_any_element());
        }
        rows
    }

    fn install_all_row(&self, p: ThemePalette, pending: usize, cx: &mut Context<Self>) -> Div {
        let text = if pending == 0 {
            format!("Every enabled agent folder has Wells skill {BINARY_VERSION}.")
        } else {
            format!("{pending} agent folder(s) are missing or behind {BINARY_VERSION}.")
        };
        let control = (pending > 0).then(|| {
            primary(p, "skills-wells-install-all", "Install for all agents")
                .on_click(cx.listener(|view, _, _, cx| view.install_wells_skill_everywhere(cx)))
                .into_any_element()
        });
        detail_row(p, "Install", text, control)
    }

    fn replace_row(&self, p: ThemePalette, edited: &[TargetId], cx: &mut Context<Self>) -> Div {
        let names: Vec<&str> = edited.iter().map(|t| t.label()).collect();
        let text = format!("Edited in {}; not updated automatically.", names.join(", "));
        let control =
            if self.skills.confirm_replace {
                div()
                    .flex()
                    .gap_1()
                    .child(
                        primary(p, "skills-wells-replace-confirm", "Back up and replace").on_click(
                            cx.listener(|view, _, _, cx| view.replace_edited_wells_skill(cx)),
                        ),
                    )
                    .child(action(p, "skills-wells-replace-cancel", "Cancel").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.skills.confirm_replace = false;
                            cx.notify();
                        }),
                    ))
                    .into_any_element()
            } else {
                action(
                    p,
                    "skills-wells-replace",
                    format!("Replace with {BINARY_VERSION}…"),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.skills.confirm_replace = true;
                    cx.notify();
                }))
                .into_any_element()
            };
        detail_row(p, "Edited", text, Some(control))
    }
}

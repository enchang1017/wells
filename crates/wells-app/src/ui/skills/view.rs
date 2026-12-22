use gpui::{AnyElement, Context, Div, FontWeight, Stateful, div, prelude::*, px, rgb};
use wells_core::skills::{
    Scope, SkillKind, SkillSource, TargetId, TargetStatus, TrustState, status_for,
};

use super::SkillsFilter;
use crate::theme::ThemePalette;
use crate::ui::settings::widgets::{
    action, group, info_line, primary, row, segment, short_path, status_text, switch,
};
use crate::ui::{WellsAppView, with_hit_target};

pub(super) const AUTO_SYNC_HELP: &str = "While Wells is open, sync personal skills after you change them. Edited copies and folders Wells didn't create are never touched. Project skills always need Sync now.";

fn status_color(p: ThemePalette, status: TargetStatus) -> u32 {
    match status {
        TargetStatus::Synced => p.accent_emerald,
        TargetStatus::Outdated | TargetStatus::OutOfSync | TargetStatus::Missing => p.accent_amber,
        TargetStatus::Edited | TargetStatus::Conflict => p.accent_red,
        _ => p.text_muted,
    }
}

fn badge(p: ThemePalette, text: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .rounded_full()
        .border_1()
        .border_color(rgb(p.border))
        .text_xs()
        .text_color(rgb(p.text_secondary))
        .child(text)
}

impl WellsAppView {
    pub(in crate::ui) fn render_skills_page(
        &mut self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut page = Vec::new();
        if let Some(text) = self.skills.notice.clone() {
            page.push(info_line(p, "skills-notice", p.text_secondary, text).into_any_element());
        }
        if let Some(err) = self.skills.error.clone() {
            page.push(info_line(p, "skills-error", p.accent_amber, err).into_any_element());
        }
        if self.skills.snapshot.is_none() {
            let text = if self.skills.loading {
                "Loading skills…"
            } else {
                "No skills loaded yet."
            };
            page.push(status_text(p.text_muted, text).into_any_element());
            return page;
        }
        page.push(group(p, "Auto-sync", self.render_auto_sync_rows(p, cx)).into_any_element());
        page.push(group(p, "Agent directories", self.render_target_rows(p, cx)).into_any_element());
        page.push(self.render_skill_filters(p, cx).into_any_element());
        page.push(group(p, "Skills", self.render_skill_rows(p, cx)).into_any_element());
        if let Some(detail) = self.render_skill_detail(p, cx) {
            page.push(detail);
        }
        page.push(self.render_skills_footer(p, cx).into_any_element());
        if let Some(preview) = self.render_skills_preview(p) {
            page.push(preview);
        }
        page
    }

    fn render_auto_sync_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let on = self.skills.auto_sync_on();
        let toggle =
            switch(p, "skills-auto-sync", on).on_click(cx.listener(move |view, _, _, cx| {
                let message = if on {
                    "Auto-sync is off"
                } else {
                    "Auto-sync is on while Wells is open"
                };
                view.edit_skills_config(
                    |config, arg| config.with_auto_sync(arg == "on"),
                    if on { "off" } else { "on" }.to_owned(),
                    message.to_owned(),
                    cx,
                );
            }));
        let mut rows =
            vec![row(p, "Auto-sync personal skills", AUTO_SYNC_HELP, toggle).into_any_element()];
        if on {
            let auto = &self.skills.auto;
            let text = match auto.last_sync_ms {
                Some(ms) => format!("Last auto-sync {} · {} skipped", ago(ms), auto.last_skipped),
                None => "Watching personal skills; nothing synced automatically yet.".to_owned(),
            };
            rows.push(
                with_hit_target(
                    div()
                        .id("skills-auto-sync-status")
                        .px_4()
                        .py_2()
                        .child(status_text(p.text_muted, text)),
                    "skills-auto-sync-status",
                )
                .into_any_element(),
            );
        }
        rows
    }

    fn render_target_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(env), Some(snap)) = (self.skills.env.as_ref(), self.skills.snapshot.as_ref())
        else {
            return Vec::new();
        };
        TargetId::ALL
            .into_iter()
            .map(|target| {
                let on = snap.loaded.config.target_enabled(target);
                let mut description = short_path(&env.global_root(target));
                if !snap.target_exists.get(&target).copied().unwrap_or(false) {
                    description.push_str(" · folder not found");
                }
                let id = format!("skills-target-{}", target.as_str());
                let toggle = switch(p, id, on).on_click(cx.listener(move |view, _, _, cx| {
                    let arg = format!("{}:{}", target.as_str(), if on { "off" } else { "on" });
                    view.edit_skills_config(
                        |config, arg| {
                            let (raw, state) = arg.split_once(':').unwrap_or_default();
                            TargetId::parse(raw).map_or_else(
                                || config.clone(),
                                |t| config.with_target(t, state == "on"),
                            )
                        },
                        arg,
                        format!("{} {}", target.label(), if on { "off" } else { "on" }),
                        cx,
                    );
                }));
                row(p, target.label(), description, toggle).into_any_element()
            })
            .collect()
    }

    fn render_skill_filters(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let mut bar = div().flex().flex_wrap().gap_1();
        for filter in SkillsFilter::ALL {
            let id = format!("skills-filter-{}", filter.id());
            let selected = self.skills.filter == filter;
            bar = bar.child(
                segment(p, id, filter.label(), selected).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.skills.filter = filter;
                        view.skills.selected = None;
                        view.skills.trust_review = false;
                        view.skills.confirm_remove = false;
                        cx.notify();
                    },
                )),
            );
        }
        bar
    }

    fn render_skill_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = self.skills.rows();
        if rows.is_empty() {
            return vec![
                row(
                    p,
                    "No skills here",
                    "Add a skill folder below, or put one in your skills folder.",
                    div(),
                )
                .into_any_element(),
            ];
        }
        rows.iter()
            .enumerate()
            .map(|(index, source)| {
                self.render_skill_row(p, index, source, cx)
                    .into_any_element()
            })
            .collect()
    }

    fn target_chips(&self, p: ThemePalette, source: &SkillSource) -> Div {
        let mut chips = div().flex().flex_wrap().gap_2();
        let Some(snap) = self.skills.snapshot.as_ref() else {
            return chips;
        };
        for target in TargetId::ALL {
            let item = snap.plan.items.iter().find(|i| {
                i.name == source.name && i.scope == source.scope && i.target == Some(target)
            });
            let status = status_for(item, snap.loaded.config.target_enabled(target));
            chips = chips.child(status_text(
                status_color(p, status),
                format!("{} {}", target.as_str(), status.label()),
            ));
        }
        chips
    }

    fn skill_row_body(&self, p: ThemePalette, source: &SkillSource) -> Div {
        let kind = match source.kind {
            SkillKind::Workflow => "Workflow",
            SkillKind::Skill => "Skill",
        };
        let scope = match source.scope {
            Scope::Builtin => "Built-in",
            Scope::Personal => "Personal",
            Scope::Project => "Project",
        };
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(source.name.clone()),
            )
            .child(badge(p, kind))
            .child(badge(p, scope));
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap_1()
            .child(title)
            .when_some(source.invalid.clone(), |el, reason| {
                el.child(status_text(p.accent_red, format!("Invalid: {reason}")))
            })
            .child(self.target_chips(p, source))
    }

    fn render_skill_row(
        &self,
        p: ThemePalette,
        index: usize,
        source: &SkillSource,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = (source.scope, source.name.clone());
        let selected = self.skills.selected.as_ref() == Some(&key);
        let id = format!("skills-row-{index}");
        let body = self.skill_row_body(p, source);
        let element = div()
            .id(id.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_4()
            .py_2()
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(p.bg_active)))
            .child(body)
            .child(self.render_enable_control(p, index, source, cx))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.skills.selected = Some(key.clone());
                view.skills.trust_review = false;
                view.skills.confirm_remove = false;
                cx.notify();
            }));
        with_hit_target(element, id)
    }

    fn render_enable_control(
        &self,
        p: ThemePalette,
        index: usize,
        source: &SkillSource,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("skills-enable-{index}");
        let trust = self.skills.trust_state(source);
        if matches!(trust, Some(TrustState::Untrusted | TrustState::Changed)) || !source.is_valid()
        {
            let label = if source.is_valid() {
                "Untrusted"
            } else {
                "Invalid"
            };
            return with_hit_target(
                div()
                    .id(id.clone())
                    .flex_none()
                    .child(status_text(p.text_muted, label)),
                id,
            )
            .into_any_element();
        }
        let enabled = self
            .skills
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.loaded.config.is_enabled(&source.name));
        let name = source.name.clone();
        switch(p, id, enabled)
            .on_click(cx.listener(move |view, _, _, cx| {
                let message = format!(
                    "{name} {}; Sync now applies it",
                    if enabled { "disabled" } else { "enabled" }
                );
                let edit = if enabled { disable } else { enable };
                view.edit_skills_config(edit, name.clone(), message, cx);
            }))
            .into_any_element()
    }

    fn render_skills_footer(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let busy = self.skills.busy;
        let mut bar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                action(p, "skills-add", "Add skill folder…")
                    .on_click(cx.listener(|view, _, _, cx| view.browse_skill_folder(cx))),
            )
            .child(
                action(p, "skills-open-folder", "Open skills folder").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.open_personal_skills_folder();
                        cx.notify();
                    },
                )),
            )
            .child(
                action(p, "skills-sync-preview", "Sync preview")
                    .on_click(cx.listener(|view, _, _, cx| view.preview_skills_sync(cx))),
            );
        if self.skills.preview.is_some() && !busy {
            bar = bar.child(
                primary(p, "skills-sync-confirm", "Sync now")
                    .on_click(cx.listener(|view, _, _, cx| view.confirm_skills_sync(cx))),
            );
        }
        bar
    }

    fn render_skills_preview(&self, p: ThemePalette) -> Option<AnyElement> {
        let plan = self.skills.preview.as_ref()?;
        let rows: Vec<AnyElement> = plan
            .items
            .iter()
            .filter(|i| i.action != wells_core::skills::Action::Unchanged)
            .map(|item| {
                let detail = item.reason.clone().unwrap_or_default();
                row(
                    p,
                    format!("{}  {}", item.label(), item.name),
                    format!("{}  {detail}", short_path(&item.dir)),
                    div(),
                )
                .into_any_element()
            })
            .collect();
        let mut all = vec![row(p, "Plan", plan.summary(), div()).into_any_element()];
        all.extend(rows);
        Some(group(p, "Sync preview", all).into_any_element())
    }
}

fn enable(
    config: &wells_core::skills::SkillsConfig,
    name: &str,
) -> wells_core::skills::SkillsConfig {
    config.with_enabled(name, true)
}

fn disable(
    config: &wells_core::skills::SkillsConfig,
    name: &str,
) -> wells_core::skills::SkillsConfig {
    config.with_enabled(name, false)
}

fn ago(ms: u64) -> String {
    let secs = wells_core::skills::now_ms().saturating_sub(ms) / 1000;
    match secs {
        0..=9 => "just now".to_owned(),
        10..=119 => format!("{secs}s ago"),
        _ => format!("{}m ago", secs / 60),
    }
}

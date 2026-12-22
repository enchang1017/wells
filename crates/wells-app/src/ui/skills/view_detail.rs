use gpui::{AnyElement, Context, Div, FontWeight, PathPromptOptions, div, prelude::*, px, rgb};
use wells_core::skills::{Scope, SkillSource, TargetId, TrustState, WELLS_SKILL_NAME, status_for};

use crate::theme::ThemePalette;
use crate::ui::WellsAppView;
use crate::ui::settings::widgets::{action, detail_row, group, primary, short_path, status_text};

const PREVIEW_CHARS: usize = 20_000;

impl WellsAppView {
    pub(super) fn render_skill_detail(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let source = self.skills.selected_source()?;
        let mut rows: Vec<AnyElement> = vec![
            detail_row(p, "Description", source.description.clone(), None).into_any_element(),
            self.source_row(p, source, cx).into_any_element(),
            detail_row(p, "Files", files_label(source), None).into_any_element(),
            detail_row(p, "Tree sha256", source.tree_sha256.clone(), None).into_any_element(),
        ];
        if let Some(reason) = &source.invalid {
            rows.push(detail_row(p, "Invalid", reason.clone(), None).into_any_element());
        }
        rows.extend(self.target_detail_rows(p, source));
        if source.scope == Scope::Builtin && source.name == WELLS_SKILL_NAME {
            rows.extend(self.render_wells_install_rows(p, cx));
        }
        if let Some(trust) = self.skills.trust_state(source) {
            rows.push(self.trust_row(p, trust, cx).into_any_element());
        }
        if self.skills.trust_review {
            rows.push(self.trust_review(p, source, cx).into_any_element());
        }
        if source.scope != Scope::Builtin {
            rows.push(self.remove_row(p, cx).into_any_element());
        }
        Some(group(p, &format!("{} details", source.name), rows).into_any_element())
    }

    fn source_row(&self, p: ThemePalette, source: &SkillSource, cx: &mut Context<Self>) -> Div {
        if source.scope == Scope::Builtin {
            return detail_row(p, "Source", "Built into Wells", None);
        }
        let origin = source.origin.clone();
        let reveal = action(p, "skills-reveal", "Reveal in Finder")
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_with_finder(vec!["-R".to_owned(), origin.display().to_string()]);
                cx.notify();
            }))
            .into_any_element();
        detail_row(p, "Source", short_path(&source.origin), Some(reveal))
    }

    fn target_detail_rows(&self, p: ThemePalette, source: &SkillSource) -> Vec<AnyElement> {
        let Some(snap) = self.skills.snapshot.as_ref() else {
            return Vec::new();
        };
        TargetId::ALL
            .into_iter()
            .map(|target| {
                let item = snap.plan.items.iter().find(|i| {
                    i.name == source.name && i.scope == source.scope && i.target == Some(target)
                });
                let status = status_for(item, snap.loaded.config.target_enabled(target));
                let text = match item {
                    Some(item) => format!(
                        "{} · {}{}",
                        status.label(),
                        item.dir.display(),
                        item.reason
                            .as_ref()
                            .map(|r| format!(" · {r}"))
                            .unwrap_or_default()
                    ),
                    None => status.label().to_owned(),
                };
                detail_row(p, target.label(), text, None).into_any_element()
            })
            .collect()
    }

    fn trust_row(&self, p: ThemePalette, trust: TrustState, cx: &mut Context<Self>) -> Div {
        let control = if trust == TrustState::Trusted {
            action(p, "skills-untrust", "Untrust")
                .on_click(cx.listener(|view, _, _, cx| view.untrust_selected_skill(cx)))
                .into_any_element()
        } else {
            action(p, "skills-trust", "Review & trust…")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.skills.trust_review = true;
                    cx.notify();
                }))
                .into_any_element()
        };
        detail_row(p, "Trust", trust.as_str(), Some(control))
    }

    fn trust_review(
        &self,
        p: ThemePalette,
        source: &SkillSource,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let text = source
            .read_file("SKILL.md")
            .map(|b| {
                String::from_utf8_lossy(&b)
                    .chars()
                    .take(PREVIEW_CHARS)
                    .collect::<String>()
            })
            .unwrap_or_else(|err| err);
        let execs = source.executable_count();
        div()
            .id("skills-trust-review")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .child(status_text(p.accent_amber, format!(
                "Read everything before trusting. {} file(s), {execs} executable. Agents follow these instructions.",
                source.files.len()
            )))
            .child(status_text(p.text_secondary, files_label(source)))
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(p.bg_input))
                    .text_xs()
                    .font_family("Menlo")
                    .text_color(rgb(p.text_primary))
                    .child(text),
            )
            .child(
                div().flex().gap_2().child(
                    primary(p, "skills-trust-confirm", "Confirm")
                        .on_click(cx.listener(|view, _, _, cx| view.trust_selected_skill(cx))),
                ).child(action(p, "skills-trust-cancel", "Cancel").on_click(cx.listener(|view, _, _, cx| {
                    view.skills.trust_review = false;
                    cx.notify();
                }))),
            )
    }

    fn remove_row(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let mut controls =
            div()
                .flex()
                .gap_1()
                .child(action(p, "skills-remove", "Remove…").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.skills.confirm_remove = true;
                        cx.notify();
                    },
                )));
        if self.skills.confirm_remove {
            controls = controls.child(
                primary(p, "skills-remove-confirm", "Delete source and copies")
                    .on_click(cx.listener(|view, _, _, cx| view.remove_selected_skill(cx))),
            );
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .py_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text_muted))
                    .min_w(px(0.0))
                    .child("Removes the source folder and the unedited copies Wells wrote."),
            )
            .child(controls)
    }

    pub(super) fn browse_skill_folder(&mut self, cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add skill folder".into()),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(paths))) = chooser.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = view.update(cx, |view, cx| view.add_skill_folder(path, cx));
            }
        })
        .detach();
    }

    pub(super) fn open_personal_skills_folder(&mut self) {
        let Some(dir) = self.skills.env.as_ref().map(|e| e.personal_dir.clone()) else {
            return;
        };
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.skills.notice = Some(format!("Cannot create {}: {err}", dir.display()));
            return;
        }
        self.open_with_finder(vec![dir.display().to_string()]);
    }

    pub(super) fn open_with_finder(&mut self, args: Vec<String>) {
        #[cfg(not(test))]
        {
            let _ = std::process::Command::new("/usr/bin/open")
                .args(&args)
                .spawn();
        }
        self.skills.opened.push(args);
    }
}

fn files_label(source: &SkillSource) -> String {
    let names: Vec<String> = source
        .files
        .iter()
        .map(|f| {
            let exec = if f.executable { ", executable" } else { "" };
            format!("{} ({:.1} KiB{exec})", f.rel, f.size as f64 / 1024.0)
        })
        .collect();
    names.join(", ")
}

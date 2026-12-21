use gpui::{Context, Div, FontWeight, Stateful, div, prelude::*, px, rgb};

use super::super::space_scope::display_folder;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::{caption, mono, primary_button, small_button};
use super::{NotRepo, TargetRule};

fn not_repo_text(chrome: ThemePalette, not_repo: &NotRepo) -> Div {
    let hint = match not_repo.target.rule {
        TargetRule::Space { .. } => {
            "The Git view uses the Space's folder. Set it to a repository, or choose a folder."
        }
        TargetRule::Team { .. } => "The Git view uses the team's folder or worktree.",
        TargetRule::Chosen => "Choose another folder, or open a repository from a Space.",
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(chrome.text_primary))
                .child("This folder isn't a git repository"),
        )
        .child(with_hit_target(
            mono(not_repo.target.describe(), chrome.accent),
            "git-not-repo-path",
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child(hint),
        )
}

impl WellsAppView {
    fn space_repo_button(&self, index: usize, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let chrome = self.workspace_chrome();
        let not_repo = self.panels.workbench.not_repo.as_ref()?;
        let repo = not_repo.repos.get(index)?;
        let label = format!("Open {} · {}", repo.space, display_folder(&repo.root));
        let root = repo.root.clone();
        let selector = format!("git-space-repo-{index}");
        Some(
            small_button(chrome, selector, label).on_click(cx.listener(move |view, _, _, cx| {
                view.use_git_folder(root.clone(), cx);
                cx.notify();
            })),
        )
    }

    fn not_repo_buttons(&self, not_repo: &NotRepo, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let space = matches!(not_repo.target.rule, TargetRule::Space { .. });
        let set_space = space.then(|| {
            primary_button(
                chrome,
                "git-set-space-folder",
                "Set Space folder…",
                chrome.accent,
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.pick_git_folder(Self::set_space_git_folder, cx);
                cx.notify();
            }))
        });
        let choose = small_button(chrome, "git-choose-folder", "Choose folder…").on_click(
            cx.listener(|view, _, _, cx| {
                view.pick_git_folder(Self::use_git_folder, cx);
                cx.notify();
            }),
        );
        div()
            .flex()
            .items_center()
            .gap_2()
            .children(set_space)
            .child(choose)
    }

    pub(super) fn render_not_repo(&self, not_repo: &NotRepo, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut repos = div().flex().flex_col().items_center().gap_1();
        if !not_repo.repos.is_empty() {
            repos = repos.child(caption(chrome, "REPOSITORIES IN YOUR SPACES").pt_2());
        }
        for index in 0..not_repo.repos.len() {
            repos = repos.children(self.space_repo_button(index, cx));
        }
        with_hit_target(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(not_repo_text(chrome, not_repo))
                .child(self.not_repo_buttons(not_repo, cx))
                .child(repos),
            "git-not-repo",
        )
    }
}

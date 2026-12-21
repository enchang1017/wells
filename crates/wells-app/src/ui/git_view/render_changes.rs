use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px, rgb};

use super::super::space_scope::display_folder;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::{caption, mono, note, primary_button, small_button};
use super::{GitMode, Handle, NotRepo};

const MODES: [(GitMode, &str, &str); 2] = [
    (GitMode::Graph, "Graph", "git-mode-graph"),
    (GitMode::Changes, "Changes", "git-mode-changes"),
];

fn segment(chrome: ThemePalette, selector: &'static str, label: &str, on: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(selector))
        .px(px(12.0))
        .py(px(3.0))
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(rgb(if on {
            chrome.bg_active
        } else {
            chrome.bg_surface
        }))
        .text_color(rgb(if on {
            chrome.accent
        } else {
            chrome.text_secondary
        }))
        .hover(move |s| s.bg(rgb(chrome.bg_hover)))
        .child(label.to_owned())
}

fn not_repo_text(chrome: ThemePalette, not_repo: &NotRepo) -> Div {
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
            mono(display_folder(&not_repo.dir), chrome.accent),
            "git-not-repo-path",
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child("Wells looked in this folder and its parents and found no .git."),
        )
}

impl WellsAppView {
    pub(super) fn render_mode_toggle(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let current = self.panels.workbench.mode;
        let mut toggle = div()
            .flex()
            .flex_none()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border))
            .overflow_hidden();
        for (index, (mode, label, selector)) in MODES.into_iter().enumerate() {
            let seg = segment(chrome, selector, label, mode == current)
                .when(index > 0, |s| {
                    s.border_l_1().border_color(rgb(chrome.border))
                })
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.set_git_mode(mode);
                    cx.notify();
                }));
            toggle = toggle.child(with_hit_target(seg, selector));
        }
        toggle
    }

    fn render_changes_list(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some(status) = self.panels.workbench.status() else {
            return div();
        };
        let lists = with_hit_target(
            div()
                .id("git-changes-lists")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(self.render_wip_lists(status, cx)),
            "git-changes-lists",
        );
        div()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(chrome.bg_surface))
            .child(lists)
            .child(self.render_commit_box(status, cx).flex_none())
    }

    fn render_changes_diff(&self, cx: &mut Context<Self>) -> Div {
        if self.panels.workbench.diff.is_some() {
            return self.render_diff_pane(cx);
        }
        let chrome = self.workspace_chrome();
        let clean = self
            .panels
            .workbench
            .status()
            .is_none_or(crate::review::WorkingStatus::is_clean);
        let text = if clean {
            "Nothing to commit: the working tree is clean"
        } else {
            "Select a file to see its diff"
        };
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .child(note(chrome, "git-changes-placeholder", text))
    }

    pub(super) fn render_changes_body(&self, cx: &mut Context<Self>) -> Div {
        let width = self.panels.workbench.widths.changes;
        with_hit_target(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .child(self.render_changes_list(cx).w(px(width)).flex_none())
                .child(self.splitter(Handle::Changes, cx).w(px(5.0)).h_full())
                .child(self.render_changes_diff(cx)),
            "git-changes",
        )
    }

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

    pub(super) fn render_not_repo(&self, not_repo: &NotRepo, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let choose = primary_button(chrome, "git-choose-folder", "Choose folder…", chrome.accent)
            .on_click(cx.listener(|view, _, _, cx| {
                view.choose_git_folder(cx);
                cx.notify();
            }));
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
                .child(choose)
                .child(repos),
            "git-not-repo",
        )
    }
}

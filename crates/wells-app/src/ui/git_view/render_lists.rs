use gpui::{Context, Div, SharedString, Stateful, div, prelude::*, px, rgb};

use super::super::WellsAppView;
use super::super::team_workspace::button;
use super::render::{mono, note, section, stop};
use super::{GitField, GitTab, Pending};
use crate::review::{BranchRef, GitOp, LogCommit, PatchSource, StashEntry, StashVerb};

fn commit_title(commit: &LogCommit) -> String {
    if commit.refs.is_empty() {
        commit.subject.clone()
    } else {
        format!("({}) {}", commit.refs, commit.subject)
    }
}

fn list_pane(id: &'static str) -> Stateful<Div> {
    div().id(id).flex_1().min_h(px(0.0)).overflow_y_scroll()
}

impl WellsAppView {
    pub(super) fn render_git_branches(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let Some(snapshot) = bench.snapshot() else {
            return list_pane("git-branches");
        };
        let start = bench
            .branch_start
            .as_deref()
            .map_or("from HEAD".to_owned(), |s| format!("from {s}"));
        let create = div()
            .flex()
            .items_center()
            .gap_2()
            .p_3()
            .child(div().w(px(280.0)).child(self.text_field(
                GitField::BranchName,
                "git-branch-name",
                &bench.branch_name,
                "New branch name",
                cx,
            )))
            .child(note(chrome, "git-branch-start", start))
            .child(
                stop(button(chrome, "git-branch-create", "Create & switch")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.create_branch_from_box(cx);
                        cx.notify();
                    },
                )),
            );
        let mut pane = list_pane("git-branches").child(create);
        let (local, remote): (Vec<_>, Vec<_>) = snapshot
            .branches
            .iter()
            .enumerate()
            .partition(|(_, b)| !b.remote);
        pane = pane.child(section(chrome, format!("Local ({})", local.len())));
        for (index, branch) in local {
            pane = pane.child(self.render_branch_row(index, branch, cx));
        }
        pane = pane.child(section(chrome, format!("Remote ({})", remote.len())));
        for (index, branch) in remote {
            pane = pane.child(self.render_branch_row(index, branch, cx));
        }
        pane
    }

    fn render_branch_row(&self, index: usize, branch: &BranchRef, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let marker = if branch.current { "● " } else { "  " };
        let detail = match (&branch.upstream, branch.track.is_empty()) {
            (Some(up), true) => format!("{} · ↔ {up}", branch.sha),
            (Some(up), false) => format!("{} · ↔ {up} ({})", branch.sha, branch.track),
            (None, _) => branch.sha.clone(),
        };
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(2.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_xs()
                    .text_color(rgb(if branch.current {
                        chrome.accent
                    } else {
                        chrome.text_primary
                    }))
                    .child(format!("{marker}{}", branch.name)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(detail),
            )
            .child(
                div()
                    .w(px(220.0))
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(branch.subject.clone()),
            );
        row.children(self.branch_actions(index, branch, cx))
    }

    fn branch_actions(
        &self,
        index: usize,
        branch: &BranchRef,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let chrome = self.workspace_chrome();
        let mut actions = Vec::new();
        if branch.current {
            return actions;
        }
        let name = branch.name.clone();
        actions.push(
            stop(button(chrome, format!("git-switch-{index}"), "Switch")).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.switch_to_branch(&name, cx);
                    cx.notify();
                },
            )),
        );
        if !branch.remote {
            let name = branch.name.clone();
            actions.push(
                stop(button(chrome, format!("git-delete-{index}"), "Delete…")).on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.ask_git_confirm(Pending::DeleteBranch {
                            name: name.clone(),
                            force: false,
                        });
                        cx.notify();
                    }),
                ),
            );
        }
        actions
    }

    pub(super) fn render_git_history(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let Some(snapshot) = bench.snapshot() else {
            return div();
        };
        let mut list = div()
            .id("git-log")
            .w(px(520.0))
            .flex_none()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(chrome.border_subtle));
        if snapshot.log.commits.is_empty() {
            list = list.child(note(chrome, "git-log-empty", "No commits yet"));
        }
        for (index, commit) in snapshot.log.commits.iter().enumerate() {
            let graph = snapshot.graph.get(index).cloned().unwrap_or_default();
            list = list.child(self.render_commit_row(index, commit, graph, cx));
        }
        if snapshot.log.more {
            list = list.child(stop(button(chrome, "git-log-more", "Load more")).on_click(
                cx.listener(|view, _, _, cx| {
                    view.load_more_log(cx);
                    cx.notify();
                }),
            ));
        }
        div().flex_1().min_h(px(0.0)).flex().child(list).child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(self.render_commit_files(cx))
                .child(self.render_workbench_diff(cx)),
        )
    }

    fn render_commit_row(
        &self,
        index: usize,
        commit: &LogCommit,
        graph: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let selected = self
            .panels
            .workbench
            .commit
            .as_ref()
            .is_some_and(|c| c.sha == commit.sha);
        let sha = commit.sha.clone();
        let pick = button(
            chrome,
            format!("git-commit-row-{index}"),
            commit_title(commit),
        )
        .flex_1()
        .min_w(px(0.0))
        .when(selected, |b| b.bg(rgb(chrome.bg_active)))
        .on_click(cx.listener(move |view, _, _, cx| {
            view.select_workbench_commit(sha.clone(), cx);
            cx.notify();
        }));
        div()
            .flex()
            .items_center()
            .px_2()
            .child(
                div()
                    .w(px(90.0))
                    .flex_none()
                    .child(mono(graph, chrome.accent)),
            )
            .child(pick)
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(format!("{} · {}", commit.short(), commit.author)),
            )
            .child(self.branch_here_button(index, commit.short(), cx))
    }

    fn branch_here_button(
        &self,
        index: usize,
        short: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let start = short.to_owned();
        let chrome = self.workspace_chrome();
        stop(button(
            chrome,
            format!("git-branch-from-{index}"),
            "Branch…",
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            let bench = &mut view.panels.workbench;
            bench.branch_start = Some(start.clone());
            bench.tab = GitTab::Branches;
            view.focus_git_field(GitField::BranchName);
            cx.notify();
        }))
    }

    fn render_commit_files(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some(commit) = &self.panels.workbench.commit else {
            return note(chrome, "git-commit-note", "Click a commit to see its files");
        };
        let files = match &commit.files {
            None => return note(chrome, "git-commit-note", "Loading files…"),
            Some(Err(err)) => return note(chrome, "git-commit-note", err.clone()),
            Some(Ok(files)) => files,
        };
        let mut list = div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle));
        for (index, change) in files.iter().enumerate() {
            let pick = (PatchSource::Commit(commit.sha.clone()), change.path.clone());
            list = list.child(
                button(
                    chrome,
                    format!("git-commit-file-{index}"),
                    format!("{} {}", change.kind.letter(), change.label()),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.select_workbench_diff(pick.0.clone(), pick.1.clone(), cx);
                    cx.notify();
                })),
            );
        }
        list
    }

    pub(super) fn render_git_stashes(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let push = div()
            .flex()
            .items_center()
            .gap_2()
            .p_3()
            .child(div().w(px(320.0)).child(self.text_field(
                GitField::StashMessage,
                "git-stash-message",
                &bench.stash_message,
                "Stash message (optional)",
                cx,
            )))
            .child(
                stop(button(chrome, "git-stash-push", "Stash all changes")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.stash_from_box(cx);
                        cx.notify();
                    },
                )),
            )
            .child(note(chrome, "git-stash-note", "Includes untracked files"));
        let mut pane = list_pane("git-stashes").child(push);
        let stashes = bench
            .snapshot()
            .map(|s| s.stashes.as_slice())
            .unwrap_or_default();
        if stashes.is_empty() {
            pane = pane.child(note(chrome, "git-stash-empty", "No stashes"));
        }
        for (index, entry) in stashes.iter().enumerate() {
            pane = pane.child(self.render_stash_row(index, entry, cx));
        }
        pane
    }

    fn render_stash_row(&self, index: usize, entry: &StashEntry, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(2.0))
            .child(
                div()
                    .w(px(80.0))
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(entry.name.clone()),
            )
            .child(div().flex_1().text_xs().child(entry.message.clone()));
        for (verb, label) in [(StashVerb::Apply, "Apply"), (StashVerb::Pop, "Pop")] {
            let op = GitOp::Stash {
                verb,
                index: entry.index,
            };
            let selector: SharedString = format!("git-stash-{}-{index}", verb.as_str()).into();
            row = row.child(stop(button(chrome, selector, label)).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.request_git_op(op.clone(), cx);
                    cx.notify();
                },
            )));
        }
        let drop = entry.clone();
        row.child(
            stop(button(chrome, format!("git-stash-drop-{index}"), "Drop…")).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.ask_git_confirm(Pending::DropStash(drop.clone()));
                    cx.notify();
                },
            )),
        )
    }
}

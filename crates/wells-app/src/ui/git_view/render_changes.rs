use gpui::{Context, Div, Stateful, div, prelude::*, px, rgb};

use super::super::team_workspace::button;
use super::super::{ThemePalette, WellsAppView};
use super::GitField;
use super::render::{note, section, stop};
use crate::review::{Change, ChangeKind, GitOp, PatchSource, WorkingStatus, summary_hint};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Staged,
    Unstaged,
    Conflicted,
}

fn kind_color(chrome: ThemePalette, kind: ChangeKind) -> u32 {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => chrome.accent_emerald,
        ChangeKind::Deleted | ChangeKind::Conflicted => chrome.accent_red,
        _ => chrome.accent_amber,
    }
}

fn source_for(area: Area, change: &Change) -> PatchSource {
    match (area, change.kind) {
        (Area::Staged, _) => PatchSource::Staged,
        (_, ChangeKind::Untracked) => PatchSource::Untracked,
        _ => PatchSource::Unstaged,
    }
}

impl WellsAppView {
    pub(super) fn render_git_changes(&self, cx: &mut Context<Self>) -> Div {
        let Some(status) = self.panels.workbench.status() else {
            return div();
        };
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .child(
                div()
                    .id("git-changes-list")
                    .w(px(400.0))
                    .flex_none()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(rgb(self.workspace_chrome().border_subtle))
                    .child(self.render_commit_box(status, cx))
                    .child(self.render_change_area(status, Area::Conflicted, cx))
                    .child(self.render_change_area(status, Area::Staged, cx))
                    .child(self.render_change_area(status, Area::Unstaged, cx)),
            )
            .child(self.render_workbench_diff(cx))
    }

    fn render_commit_box(&self, status: &WorkingStatus, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(self.text_field(
                GitField::Message,
                "git-message",
                &bench.message,
                "Message (first line is the summary, ⌘↩ to commit)",
                cx,
            ))
            .children(
                summary_hint(&bench.message).map(|hint| note(chrome, "git-summary-hint", hint)),
            )
            .child(self.render_commit_buttons(status.staged.len(), cx))
    }

    fn render_commit_buttons(&self, staged: usize, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let amending = self.panels.workbench.amend;
        let (label, check) = if amending {
            ("Amend ⌘↩", "☑ Amend")
        } else {
            ("Commit ⌘↩", "☐ Amend")
        };
        let amend = stop(button(chrome, "git-amend", check))
            .on_click(cx.listener(|view, _, _, cx| view.toggle_amend(cx)));
        let commit = stop(button(chrome, "git-commit", label))
            .border_1()
            .border_color(rgb(chrome.accent))
            .text_color(rgb(chrome.accent))
            .on_click(cx.listener(|view, _, _, cx| {
                view.commit_from_box(cx);
                cx.notify();
            }));
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(amend)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(note(chrome, "git-staged-count", format!("{staged} staged")))
                    .child(commit),
            )
    }

    fn toggle_amend(&mut self, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        bench.amend = !bench.amend;
        if bench.amend && bench.message.trim().is_empty() {
            let root = bench.snapshot().map(|s| s.root.clone());
            let options = self.panels.review.options.clone();
            if let Some(root) = root {
                cx.spawn(async move |this, cx| {
                    let message = cx
                        .background_executor()
                        .spawn(async move {
                            crate::review::last_commit_message(
                                std::path::Path::new(&root),
                                &options,
                            )
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        let bench = &mut view.panels.workbench;
                        if let Ok(message) = message
                            && bench.amend
                            && bench.message.is_empty()
                        {
                            bench.message = message;
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn render_change_area(
        &self,
        status: &WorkingStatus,
        area: Area,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let (list, title, prefix) = match area {
            Area::Staged => (&status.staged, "Staged", "git-staged"),
            Area::Unstaged => (&status.unstaged, "Changes", "git-change"),
            Area::Conflicted => (&status.conflicted, "Conflicts", "git-conflict"),
        };
        if list.is_empty() && area == Area::Conflicted {
            return div();
        }
        let mut header = section(chrome, format!("{title} ({})", list.len()));
        header = match area {
            Area::Staged if !list.is_empty() => header.child(self.bulk_button(
                "git-unstage-all",
                "Unstage all",
                GitOp::UnstageAll,
                cx,
            )),
            Area::Unstaged if !list.is_empty() => header.child(
                div()
                    .flex()
                    .child(self.discard_all_button(cx))
                    .child(self.bulk_button("git-stage-all", "Stage all", GitOp::StageAll, cx)),
            ),
            _ => header,
        };
        let mut body = div().flex().flex_col().child(header);
        for (index, change) in list.iter().enumerate() {
            body = body.child(self.render_change_row(area, prefix, index, change, cx));
        }
        if area == Area::Unstaged && status.hidden() > 0 {
            body = body.child(note(
                chrome,
                "git-changes-more",
                format!("+{} more not shown", status.hidden()),
            ));
        }
        body
    }

    fn bulk_button(
        &self,
        selector: &'static str,
        label: &'static str,
        op: GitOp,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        stop(button(self.workspace_chrome(), selector, label)).on_click(cx.listener(
            move |view, _, _, cx| {
                view.request_git_op(op.clone(), cx);
                cx.notify();
            },
        ))
    }

    fn discard_all_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        stop(button(
            self.workspace_chrome(),
            "git-discard-all",
            "Discard all",
        ))
        .on_click(cx.listener(|view, _, _, cx| {
            if let Err(err) = view.ask_discard(None) {
                view.state.status_banner = Some(err);
            }
            cx.notify();
        }))
    }

    fn render_change_row(
        &self,
        area: Area,
        prefix: &str,
        index: usize,
        change: &Change,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let source = source_for(area, change);
        let selected = self
            .panels
            .workbench
            .diff
            .as_ref()
            .is_some_and(|d| d.path == change.path && d.source == source);
        let pick = (source, change.path.clone());
        let row = button(chrome, format!("{prefix}-{index}"), change.label())
            .flex_1()
            .min_w(px(0.0))
            .gap_2()
            .when(selected, |row| row.bg(rgb(chrome.bg_active)))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_workbench_diff(pick.0.clone(), pick.1.clone(), cx);
                cx.notify();
            }));
        let letter = div()
            .w(px(16.0))
            .flex_none()
            .text_xs()
            .text_color(rgb(kind_color(chrome, change.kind)))
            .child(change.kind.letter().to_string());
        div()
            .id(gpui::SharedString::from(format!("{prefix}-row-{index}")))
            .flex()
            .items_center()
            .px_2()
            .child(letter)
            .child(row)
            .children(self.change_actions(area, index, change, cx))
    }

    fn change_actions(
        &self,
        area: Area,
        index: usize,
        change: &Change,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let chrome = self.workspace_chrome();
        let mut actions = Vec::new();
        if area == Area::Unstaged {
            let discard = change.clone();
            actions.push(
                stop(button(chrome, format!("git-discard-{index}"), "↺")).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.ask_git_confirm(super::Pending::Discard(vec![discard.clone()]));
                        cx.notify();
                    },
                )),
            );
        }
        let (selector, label, op) = match area {
            Area::Staged => (
                format!("git-unstage-{index}"),
                "−",
                GitOp::Unstage(change.paths()),
            ),
            _ => (
                format!("git-stage-{index}"),
                "+",
                GitOp::Stage(vec![change.path.clone()]),
            ),
        };
        actions.push(stop(button(chrome, selector, label)).on_click(cx.listener(
            move |view, _, _, cx| {
                view.request_git_op(op.clone(), cx);
                cx.notify();
            },
        )));
        actions
    }
}

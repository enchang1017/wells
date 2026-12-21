use gpui::{Context, Div, SharedString, Stateful, div, prelude::*, px, rgb};

use super::super::team_workspace::ellipsis;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::render_detail::kind_color;
use super::widgets::{caption, mono, note, primary_button, small_button};
use super::{GitField, Pending};
use crate::review::{
    Change, ChangeKind, GitOp, HistoryOp, PatchSource, WorkingStatus, summary_hint,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Staged,
    Unstaged,
}

fn source_for(area: Area, change: &Change) -> PatchSource {
    match (area, change.kind) {
        (Area::Staged, _) => PatchSource::Staged,
        (_, ChangeKind::Untracked) => PatchSource::Untracked,
        _ => PatchSource::Unstaged,
    }
}

fn file_row(
    chrome: ThemePalette,
    selector: &str,
    change: &Change,
    selected: bool,
) -> Stateful<Div> {
    let letter = mono(
        change.kind.letter().to_string(),
        kind_color(chrome, change.kind),
    );
    div()
        .id(SharedString::from(selector.to_owned()))
        .h(px(24.0))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(selected, |r| r.bg(rgb(chrome.bg_active)))
        .hover(move |r| r.bg(rgb(chrome.bg_hover)))
        .child(letter.w(px(12.0)))
        .child(ellipsis(change.label()).flex_1().text_xs())
}

impl WellsAppView {
    fn op_button(
        &self,
        selector: String,
        label: &'static str,
        op: GitOp,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        small_button(self.workspace_chrome(), selector, label).on_click(cx.listener(
            move |view, _, _, cx| {
                view.request_git_op(op.clone(), cx);
                cx.notify();
            },
        ))
    }

    fn area_header(&self, area: Area, count: usize, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let title = match area {
            Area::Staged => format!("STAGED ({count})"),
            Area::Unstaged => format!("UNSTAGED ({count})"),
        };
        let mut actions = div().flex().gap_1();
        if count > 0 {
            actions = match area {
                Area::Staged => actions.child(self.op_button(
                    "git-unstage-all".into(),
                    "Unstage all",
                    GitOp::UnstageAll,
                    cx,
                )),
                Area::Unstaged => actions
                    .child(
                        small_button(chrome, "git-discard-all", "Discard all").on_click(
                            cx.listener(|view, _, _, cx| {
                                if let Err(err) = view.ask_discard(None) {
                                    view.state.status_banner = Some(err);
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(self.op_button(
                        "git-stage-all".into(),
                        "Stage all",
                        GitOp::StageAll,
                        cx,
                    )),
            };
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .pt_3()
            .pb_1()
            .child(caption(chrome, title))
            .child(actions)
    }

    fn change_actions(
        &self,
        area: Area,
        index: usize,
        change: &Change,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        if area == Area::Staged {
            let op = GitOp::Unstage(change.paths());
            return vec![self.op_button(format!("git-unstage-{index}"), "−", op, cx)];
        }
        let discard = change.clone();
        let undo = small_button(self.workspace_chrome(), format!("git-discard-{index}"), "↺")
            .on_click(cx.listener(move |view, _, _, cx| {
                view.ask_git_confirm(Pending::Discard(vec![discard.clone()]));
                cx.notify();
            }));
        let stage = GitOp::Stage(vec![change.path.clone()]);
        vec![
            undo,
            self.op_button(format!("git-stage-{index}"), "+", stage, cx),
        ]
    }

    fn change_row(
        &self,
        area: Area,
        index: usize,
        change: &Change,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let prefix = if area == Area::Staged {
            "git-staged"
        } else {
            "git-change"
        };
        let selector = format!("{prefix}-{index}");
        let source = source_for(area, change);
        let diff = self.panels.workbench.diff.as_ref();
        let selected = diff.is_some_and(|d| d.path == change.path && d.source == source);
        let pick = (source, change.path.clone());
        let row = file_row(self.workspace_chrome(), &selector, change, selected)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_git_diff(pick.0.clone(), pick.1.clone(), cx);
                cx.notify();
            }))
            .children(self.change_actions(area, index, change, cx));
        with_hit_target(row, selector)
    }

    fn conflict_actions(&self, index: usize, path: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let owned = || path.to_owned();
        let sides = [
            (
                "git-ours",
                "Ours",
                HistoryOp::UseSide {
                    path: owned(),
                    theirs: false,
                },
            ),
            (
                "git-theirs",
                "Theirs",
                HistoryOp::UseSide {
                    path: owned(),
                    theirs: true,
                },
            ),
            (
                "git-resolved",
                "Resolved",
                HistoryOp::MarkResolved(vec![owned()]),
            ),
        ];
        let mut row = div().pl(px(20.0)).flex().gap_1();
        for (selector, label, op) in sides {
            let id = format!("{selector}-{index}");
            row = row.child(self.op_button(id, label, GitOp::History(op), cx));
        }
        let path = owned();
        row.child(
            small_button(chrome, format!("git-editor-{index}"), "Editor").on_click(cx.listener(
                move |view, _, _, cx| {
                    view.open_conflict_in_editor(&path);
                    cx.notify();
                },
            )),
        )
    }

    fn conflict_row(&self, index: usize, change: &Change, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let name = div()
            .flex()
            .items_center()
            .gap_2()
            .child(mono("!", chrome.accent_red).w(px(12.0)))
            .child(ellipsis(change.path.clone()).flex_1().text_xs());
        with_hit_target(
            div()
                .px_3()
                .py_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(name)
                .child(self.conflict_actions(index, &change.path, cx)),
            format!("git-conflict-{index}"),
        )
    }

    fn open_conflict_in_editor(&mut self, path: &str) {
        let Some(root) = self.panels.workbench.snapshot().map(|s| s.root.clone()) else {
            return;
        };
        let target = std::path::Path::new(&root).join(path);
        let options = &self.panels.review.options;
        let result = crate::review::plan_open_in_editor(options, &target)
            .and_then(|plan| crate::review::launch(&plan, options).map(|()| plan.label));
        self.state.status_banner = Some(match result {
            Ok(label) => format!("Opened {path} in {label}"),
            Err(err) => err,
        });
    }

    fn render_commit_actions(&self, staged: usize, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let amend = self.panels.workbench.amend;
        let (check, label) = if amend {
            ("☑ Amend last commit", "Amend  ⌘↩")
        } else {
            ("☐ Amend last commit", "Commit  ⌘↩")
        };
        let toggle = small_button(chrome, "git-amend", check)
            .border_0()
            .on_click(cx.listener(|view, _, _, cx| view.toggle_amend(cx)));
        let commit = primary_button(chrome, "git-commit", label, chrome.accent).on_click(
            cx.listener(|view, _, _, cx| {
                view.commit_from_box(cx);
                cx.notify();
            }),
        );
        let right = div()
            .flex()
            .items_center()
            .gap_2()
            .child(caption(chrome, format!("{staged} staged")))
            .child(commit);
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(toggle)
            .child(right)
    }

    pub(super) fn render_commit_box(&self, status: &WorkingStatus, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let summary = self.text_field(
            GitField::Summary,
            "git-summary",
            &bench.summary,
            "Summary (required)",
            cx,
        );
        let description = self.text_field(
            GitField::Description,
            "git-description",
            &bench.description,
            "Description",
            cx,
        );
        let hint =
            summary_hint(&bench.summary).map(|hint| note(chrome, "git-summary-hint", hint).px_0());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(rgb(chrome.border_subtle))
            .child(caption(chrome, "COMMIT MESSAGE"))
            .child(summary)
            .children(hint)
            .child(description)
            .child(self.render_commit_actions(status.staged.len(), cx))
    }

    fn toggle_amend(&mut self, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        bench.amend = !bench.amend;
        let root = bench.snapshot().map(|s| s.root.clone());
        if !bench.amend || !bench.summary.trim().is_empty() {
            cx.notify();
            return;
        }
        let options = self.panels.review.options.clone();
        let Some(root) = root else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let message = cx
                .background_executor()
                .spawn(async move {
                    crate::review::last_commit_message(std::path::Path::new(&root), &options)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let bench = &mut view.panels.workbench;
                if let Ok(message) = message
                    && bench.amend
                    && bench.summary.is_empty()
                {
                    let (summary, body) = message.split_once('\n').unwrap_or((&message, ""));
                    bench.summary = summary.to_owned();
                    bench.description = body.trim().to_owned();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_wip_panel(&self, cx: &mut Context<Self>) -> Div {
        let Some(status) = self.panels.workbench.status() else {
            return div();
        };
        self.render_wip_lists(status, cx)
            .child(self.render_commit_box(status, cx))
    }

    pub(super) fn render_wip_lists(&self, status: &WorkingStatus, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut panel = div().flex().flex_col();
        if !status.conflicted.is_empty() {
            panel = panel.child(
                caption(chrome, format!("CONFLICTS ({})", status.conflicted.len()))
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .text_color(rgb(chrome.accent_red)),
            );
            for (index, change) in status.conflicted.iter().enumerate() {
                panel = panel.child(self.conflict_row(index, change, cx));
            }
        }
        panel = panel.child(self.area_header(Area::Unstaged, status.unstaged.len(), cx));
        for (index, change) in status.unstaged.iter().enumerate() {
            panel = panel.child(self.change_row(Area::Unstaged, index, change, cx));
        }
        if status.hidden() > 0 {
            panel = panel.child(note(
                chrome,
                "git-changes-more",
                format!("+{} more not shown", status.hidden()),
            ));
        }
        panel = panel.child(self.area_header(Area::Staged, status.staged.len(), cx));
        for (index, change) in status.staged.iter().enumerate() {
            panel = panel.child(self.change_row(Area::Staged, index, change, cx));
        }
        panel
    }
}

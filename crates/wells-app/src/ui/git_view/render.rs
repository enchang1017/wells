use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Stateful, div, prelude::*, px,
    rgb,
};

use super::super::team_workspace::button;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::{GitField, GitTab, Pending};
use crate::review::{PrDraft, PushPreview};

type ToolbarAction = (
    &'static str,
    &'static str,
    fn(&mut WellsAppView, &mut Context<WellsAppView>),
);

pub(super) fn stop<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn note(chrome: ThemePalette, selector: &str, text: impl Into<SharedString>) -> Div {
    with_hit_target(
        div()
            .px_3()
            .py(px(2.0))
            .text_xs()
            .text_color(rgb(chrome.text_muted))
            .child(text.into()),
        selector,
    )
}

pub(super) fn section(chrome: ThemePalette, title: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(chrome.text_secondary))
        .child(title)
}

pub(super) fn mono(text: String, color: u32) -> Div {
    div()
        .text_xs()
        .font_family("Menlo")
        .text_color(rgb(color))
        .child(if text.is_empty() {
            " ".to_owned()
        } else {
            text
        })
}

fn field_lines(value: &str, placeholder: &str, focused: bool) -> Vec<String> {
    let shown = match (value.is_empty(), focused) {
        (true, false) => placeholder.to_owned(),
        (true, true) => "▏".to_owned(),
        (false, true) => format!("{value}▏"),
        (false, false) => value.to_owned(),
    };
    shown.split('\n').map(str::to_owned).collect()
}

fn report_output(chrome: ThemePalette, output: &str) -> Stateful<Div> {
    with_hit_target(
        div()
            .id("git-report-output")
            .mx_3()
            .mb_2()
            .p_2()
            .max_h(px(180.0))
            .overflow_y_scroll()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .children(
                output
                    .lines()
                    .take(400)
                    .map(|l| mono(l.to_owned(), chrome.text_secondary)),
            ),
        "git-report-output",
    )
}

impl WellsAppView {
    pub(super) fn text_field(
        &self,
        field: GitField,
        selector: &'static str,
        value: &str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let focused = self.git_text_focus() == Some(field);
        let lines = field_lines(value, placeholder, focused);
        let color = if value.is_empty() {
            chrome.text_muted
        } else {
            chrome.text_primary
        };
        with_hit_target(
            stop(
                div()
                    .id(selector)
                    .debug_selector(move || selector.to_owned()),
            )
            .px_2()
            .py_1()
            .min_h(px(if field.multiline() { 64.0 } else { 26.0 }))
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused {
                chrome.accent
            } else {
                chrome.border
            }))
            .bg(rgb(chrome.bg_input))
            .text_xs()
            .text_color(rgb(color))
            .cursor_text()
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.focus_git_field(field);
                cx.notify();
            }))
            .children(
                lines
                    .into_iter()
                    .map(|l| div().child(if l.is_empty() { " ".to_owned() } else { l })),
            ),
            selector,
        )
    }

    pub(in crate::ui) fn render_git_workbench(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let body = with_hit_target(div().flex_1().min_h(px(0.0)).flex().flex_col(), "git-view");
        let body = body.child(self.render_git_toolbar(cx));
        let body = body
            .children(self.render_git_running(cx))
            .children(self.render_git_report(cx))
            .children(self.render_git_pending(cx));
        match &bench.snapshot {
            None => body.child(note(chrome, "git-view-note", "Reading git status…")),
            Some(Err(err)) => body.child(note(chrome, "git-view-note", err.clone())),
            Some(Ok(_)) => body
                .child(self.render_git_tabs(cx))
                .child(self.render_git_tab_body(cx)),
        }
    }

    fn render_git_tab_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.panels.workbench.tab {
            GitTab::Changes => self.render_git_changes(cx).into_any_element(),
            GitTab::Branches => self.render_git_branches(cx).into_any_element(),
            GitTab::History => self.render_git_history(cx).into_any_element(),
            GitTab::Stashes => self.render_git_stashes(cx).into_any_element(),
        }
    }

    fn render_git_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let branch = self
            .panels
            .workbench
            .status()
            .map(|s| format!("{} · {}", s.branch.label(), s.branch.tracking()))
            .unwrap_or_default();
        let root = self
            .panels
            .workbench
            .snapshot()
            .map(|s| super::super::space_scope::display_folder(&s.root))
            .unwrap_or_default();
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(with_hit_target(
                        div().text_sm().child(branch),
                        "git-view-branch",
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_muted))
                            .child(root),
                    ),
            )
            .child(self.render_toolbar_buttons(cx))
    }

    fn render_toolbar_buttons(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let actions: [ToolbarAction; 5] = [
            ("git-refresh", "Refresh", |v, cx| v.reload_git_workbench(cx)),
            ("git-fetch", "Fetch", |v, cx| {
                v.request_git_op(crate::review::GitOp::Fetch, cx)
            }),
            ("git-pull", "Pull", |v, cx| {
                v.request_git_op(crate::review::GitOp::Pull, cx)
            }),
            ("git-push", "Push…", |v, cx| v.prepare_push(cx)),
            ("git-create-pr", "Create PR…", |v, cx| {
                v.prepare_pull_request(cx)
            }),
        ];
        let mut buttons = div().flex().gap_1();
        for (selector, label, run) in actions {
            buttons = buttons.child(stop(button(chrome, selector, label)).on_click(cx.listener(
                move |view, _, _, cx| {
                    run(view, cx);
                    cx.notify();
                },
            )));
        }
        buttons
    }

    fn render_git_running(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let text = match (&bench.running, bench.preparing) {
            (Some(running), _) => format!(
                "Running: {} · {}s",
                running.label,
                running.started.elapsed().as_secs()
            ),
            (None, Some("push")) => "Preparing the push preview…".to_owned(),
            (None, Some(_)) => "Preparing the pull request…".to_owned(),
            (None, None) => return None,
        };
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .py_1()
            .bg(rgb(chrome.bg_elevated))
            .child(note(chrome, "git-running", text).text_color(rgb(chrome.accent_amber)));
        Some(row.when(bench.running.is_some(), |row| {
            row.child(
                stop(button(chrome, "git-cancel", "Cancel")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.cancel_git_op();
                        cx.notify();
                    },
                )),
            )
        }))
    }

    fn render_git_report(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let report = self.panels.workbench.report.as_ref()?;
        let color = if report.ok {
            chrome.accent_emerald
        } else {
            chrome.accent_red
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(note(chrome, "git-report", report.message.clone()).text_color(rgb(color)))
            .child(
                stop(button(chrome, "git-report-close", "×")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.panels.workbench.report = None;
                        cx.notify();
                    },
                )),
            );
        let output = (!report.ok && !report.output.is_empty())
            .then(|| report_output(chrome, &report.output));
        Some(
            div()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(rgb(chrome.border_subtle))
                .child(header)
                .children(output),
        )
    }
}

impl WellsAppView {
    fn render_git_tabs(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let status = bench.status();
        let changes = status.map_or(0, |s| s.total);
        let stashes = bench.snapshot().map_or(0, |s| s.stashes.len());
        let tabs = [
            (
                GitTab::Changes,
                "git-tab-changes",
                format!("Changes ({changes})"),
            ),
            (GitTab::Branches, "git-tab-branches", "Branches".to_owned()),
            (GitTab::History, "git-tab-history", "History".to_owned()),
            (
                GitTab::Stashes,
                "git-tab-stashes",
                format!("Stashes ({stashes})"),
            ),
        ];
        let mut row = div()
            .flex()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle));
        for (tab, selector, label) in tabs {
            let selected = bench.tab == tab;
            row = row.child(
                stop(button(chrome, selector, label))
                    .when(selected, |b| {
                        b.bg(rgb(chrome.bg_active)).text_color(rgb(chrome.accent))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.panels.workbench.tab = tab;
                        cx.notify();
                    })),
            );
        }
        row
    }

    fn render_git_pending(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let pending = self.panels.workbench.pending.as_ref()?;
        let (title, confirm, danger) = pending_labels(pending);
        let mut panel = with_hit_target(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .m_3()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if danger {
                    chrome.accent_red
                } else {
                    chrome.accent
                }))
                .bg(rgb(chrome.bg_elevated)),
            "git-pending",
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        panel = match pending {
            Pending::Push(preview) => panel.child(push_details(chrome, preview)),
            Pending::CreatePr(draft) => panel.child(self.pr_form(draft, cx)),
            other => panel.child(note(chrome, "git-pending-detail", pending_detail(other))),
        };
        Some(panel.child(self.pending_buttons(confirm, danger, cx)))
    }

    fn pending_buttons(&self, confirm: String, danger: bool, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let color = if danger {
            chrome.accent_red
        } else {
            chrome.accent
        };
        div()
            .flex()
            .gap_2()
            .pt_1()
            .child(
                stop(button(chrome, "git-confirm", confirm))
                    .border_1()
                    .border_color(rgb(color))
                    .text_color(rgb(color))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.confirm_git_pending(cx);
                        cx.notify();
                    })),
            )
            .child(
                stop(button(chrome, "git-pending-cancel", "Cancel")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.dismiss_git_pending();
                        cx.notify();
                    },
                )),
            )
    }

    fn pr_form(&self, draft: &PrDraft, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(note(chrome, "git-pr-command", draft.command_line()))
            .child(self.text_field(GitField::PrTitle, "git-pr-title", &draft.title, "Title", cx))
            .child(self.text_field(
                GitField::PrBody,
                "git-pr-body",
                &draft.body,
                "Description",
                cx,
            ))
    }
}

fn pending_labels(pending: &Pending) -> (String, String, bool) {
    match pending {
        Pending::Discard(changes) => (
            format!(
                "Discard changes in {} file(s)? This cannot be undone.",
                changes.len()
            ),
            "Discard".to_owned(),
            true,
        ),
        Pending::DeleteBranch { name, force: false } => (
            format!("Delete branch {name}? (git branch -d)"),
            "Delete".to_owned(),
            true,
        ),
        Pending::DeleteBranch { name, force: true } => (
            format!(
                "{name} is not fully merged. Force delete it and lose its unmerged commits? (git branch -D)"
            ),
            "Force delete".to_owned(),
            true,
        ),
        Pending::DropStash(entry) => (
            format!("Drop {}? This cannot be undone.", entry.name),
            "Drop".to_owned(),
            true,
        ),
        Pending::Push(preview) => (
            format!("Push {} to {}?", preview.branch, preview.target()),
            "Confirm push".to_owned(),
            false,
        ),
        Pending::CreatePr(draft) => (
            format!("Create a {} with {}?", draft.noun(), draft.kind.cli()),
            format!("Create {}", draft.noun()),
            false,
        ),
    }
}

fn pending_detail(pending: &Pending) -> String {
    match pending {
        Pending::Discard(changes) => changes
            .iter()
            .map(|c| c.path.clone())
            .collect::<Vec<_>>()
            .join(", "),
        Pending::DropStash(entry) => entry.message.clone(),
        _ => String::new(),
    }
}

fn push_details(chrome: ThemePalette, preview: &PushPreview) -> Div {
    let mut details =
        div()
            .flex()
            .flex_col()
            .child(note(chrome, "git-push-command", preview.command_line()));
    if preview.set_upstream {
        details = details.child(note(
            chrome,
            "git-push-upstream",
            format!(
                "Sets {} as the upstream of {}",
                preview.target(),
                preview.branch
            ),
        ));
    }
    let count = if preview.more {
        format!("{}+ commits", preview.commits.len())
    } else {
        format!("{} commit(s)", preview.commits.len())
    };
    details = details.child(note(chrome, "git-push-count", count));
    for commit in &preview.commits {
        details = details.child(
            div()
                .px_3()
                .child(mono(commit.clone(), chrome.text_secondary)),
        );
    }
    details
}

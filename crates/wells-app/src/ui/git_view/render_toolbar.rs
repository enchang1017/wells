use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, FontWeight, Image, SharedString, Stateful, div, prelude::*, px, rgb,
};

use super::super::team_workspace::{button, ellipsis};
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::PromptKind;
use super::widgets::{
    BRANCH_ICON, FETCH_ICON, POP_ICON, PR_ICON, PULL_ICON, PUSH_ICON, STASH_ICON, UNDO_ICON, mono,
    note, primary_button, small_button, stop, tint, tool_button,
};
use crate::review::{ForgeState, GitOp, HistoryOp, InProgress, PrState, SequenceVerb, StashVerb};

type Run = fn(&mut WellsAppView, &mut Context<WellsAppView>);

fn run_undo(view: &mut WellsAppView, cx: &mut Context<WellsAppView>) {
    view.request_git_op(GitOp::History(HistoryOp::UndoCommit), cx);
}

fn run_push(view: &mut WellsAppView, cx: &mut Context<WellsAppView>) {
    view.prepare_push(cx);
}

fn run_fetch(view: &mut WellsAppView, cx: &mut Context<WellsAppView>) {
    view.request_git_op(GitOp::Fetch, cx);
}

fn run_branch(view: &mut WellsAppView, _: &mut Context<WellsAppView>) {
    let detail = view.panels.workbench.detail.as_ref();
    let start = detail
        .and_then(super::Detail::commit_sha)
        .map(str::to_owned);
    view.open_git_prompt(PromptKind::Branch { start });
}

fn run_stash(view: &mut WellsAppView, cx: &mut Context<WellsAppView>) {
    let message = String::new();
    view.request_git_op(GitOp::StashPush { message }, cx);
}

fn run_pop(view: &mut WellsAppView, cx: &mut Context<WellsAppView>) {
    let verb = StashVerb::Pop;
    view.request_git_op(GitOp::Stash { verb, index: 0 }, cx);
}

fn report_output(chrome: ThemePalette, output: &str) -> Stateful<Div> {
    let lines = output.lines().take(400);
    with_hit_target(
        div()
            .id("git-report-output")
            .mx_3()
            .mb_2()
            .p_2()
            .max_h(px(160.0))
            .overflow_y_scroll()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .children(lines.map(|l| mono(l.to_owned(), chrome.text_secondary))),
        "git-report-output",
    )
}

fn banner_text(what: InProgress, conflicts: usize) -> String {
    let label = what.label();
    if conflicts > 0 {
        format!(
            "{label} in progress — {conflicts} conflicted file(s). Resolve them in the WIP panel, then Continue."
        )
    } else {
        format!("{label} in progress — no conflicts left. Continue to finish it.")
    }
}

fn banner_message(chrome: ThemePalette, text: String) -> Div {
    let icon = div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(chrome.accent_amber))
        .child("⚠");
    let text = div()
        .text_xs()
        .text_color(rgb(chrome.text_primary))
        .child(text);
    div().flex().items_center().gap_2().child(icon).child(text)
}

const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

fn pr_color(chrome: ThemePalette, state: PrState) -> u32 {
    match state {
        PrState::Open => chrome.accent_emerald,
        PrState::Draft => chrome.text_secondary,
        PrState::Merged => 0xA371F7,
        PrState::Closed => chrome.accent_red,
    }
}

impl WellsAppView {
    fn toolbar_action(
        &self,
        selector: &'static str,
        icon: &Arc<Image>,
        label: String,
        enabled: bool,
        run: Run,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let enabled = enabled && self.panels.workbench.snapshot().is_some();
        tool_button(chrome, selector, icon, label)
            .when(!enabled, |b| b.opacity(0.4))
            .on_click(cx.listener(move |view, _, _, cx| {
                if enabled {
                    run(view, cx);
                }
                cx.notify();
            }))
    }

    fn pull_button(&self, label: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let enabled = self.panels.workbench.snapshot().is_some();
        tool_button(chrome, "git-pull", &PULL_ICON, label)
            .when(!enabled, |b| b.opacity(0.4))
            .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                let bench = &mut view.panels.workbench;
                if !enabled {
                    return;
                }
                bench.menu = None;
                bench.pull_menu = match bench.pull_menu {
                    Some(_) => None,
                    None => Some(event.position() + gpui::point(gpui::px(-20.0), gpui::px(24.0))),
                };
                cx.notify();
            }))
    }

    fn undo_tip(&self) -> Option<String> {
        self.check_undo_allowed().err()
    }

    fn toolbar_labels(&self) -> (String, String, bool, bool) {
        let bench = &self.panels.workbench;
        let status = bench.status();
        let ahead = status.map_or(0, |s| s.branch.ahead);
        let behind = status.map_or(0, |s| s.branch.behind);
        let push = if ahead > 0 {
            format!("Push ↑{ahead}")
        } else {
            "Push".to_owned()
        };
        let pull = if behind > 0 {
            format!("Pull ↓{behind} ▾")
        } else {
            "Pull ▾".to_owned()
        };
        let dirty = status.is_some_and(|s| !s.is_clean());
        let stashes = bench.snapshot().is_some_and(|s| !s.stashes.is_empty());
        (push, pull, dirty, stashes)
    }

    fn render_toolbar_actions(&self, cx: &mut Context<Self>) -> Div {
        let (push, pull, dirty, stashes) = self.toolbar_labels();
        let undo = self.undo_tip().is_none();
        let actions: [(&'static str, &Arc<Image>, String, bool, Run); 6] = [
            ("git-undo", &UNDO_ICON, "Undo".into(), undo, run_undo),
            ("git-push", &PUSH_ICON, push, true, run_push),
            ("git-fetch", &FETCH_ICON, "Fetch".into(), true, run_fetch),
            (
                "git-branch",
                &BRANCH_ICON,
                "Branch".into(),
                true,
                run_branch,
            ),
            ("git-stash", &STASH_ICON, "Stash".into(), dirty, run_stash),
            ("git-pop", &POP_ICON, "Pop".into(), stashes, run_pop),
        ];
        let mut row = div().flex().items_center().gap(px(2.0));
        for (index, (selector, icon, label, enabled, run)) in actions.into_iter().enumerate() {
            if index == 1 {
                row = row.child(self.pull_button(pull.clone(), cx));
            }
            row = row.child(self.toolbar_action(selector, icon, label, enabled, run, cx));
        }
        row.child(self.render_pr_control(cx))
    }

    fn render_pr_control(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let forge = self
            .panels
            .workbench
            .forge
            .as_ref()
            .and_then(|(_, s)| s.as_ref());
        let pr = forge.and_then(ForgeState::pull_request);
        let label = if pr.is_some() { "Open PR" } else { "Create PR" };
        let mut control = div()
            .flex()
            .items_center()
            .gap_1()
            .ml_2()
            .child(self.toolbar_action(
                "git-create-pr",
                &PR_ICON,
                label.to_owned(),
                true,
                |v, cx| v.open_or_create_pr(cx),
                cx,
            ));
        if let Some(pr) = pr {
            let color = pr_color(chrome, pr.state);
            control = control.child(with_hit_target(
                div()
                    .px(px(7.0))
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .rounded(px(9.0))
                    .bg(tint(color, 0x30))
                    .border_1()
                    .border_color(rgb(color))
                    .text_size(px(10.5))
                    .text_color(rgb(chrome.text_primary))
                    .child(format!("{} {}", pr.reference(), pr.state.label())),
                "git-pr-pill",
            ));
        }
        control
    }

    fn render_repo_title(&self, team: Option<String>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let branch = bench
            .status()
            .map_or_else(String::new, |s| s.branch.label());
        let root = bench
            .snapshot()
            .map(|s| s.root.as_str())
            .or_else(|| bench.not_repo.as_ref().map(|n| n.target.dir.as_str()))
            .map(super::super::space_scope::display_folder)
            .unwrap_or_default();
        let spinner =
            (bench.running.is_some() || bench.loading || bench.preparing.is_some()).then(|| {
                let tick = bench
                    .running
                    .as_ref()
                    .map_or(0, |r| r.started.elapsed().as_millis() / 90);
                mono(SPINNER[(tick as usize) % SPINNER.len()], chrome.accent)
            });
        div()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Git"),
                    )
                    .child(with_hit_target(
                        ellipsis(branch).text_xs().text_color(rgb(chrome.accent)),
                        "git-view-branch",
                    ))
                    .children(spinner),
            )
            .child(
                ellipsis(team.map_or(root.clone(), |t| format!("{t} · {root}")))
                    .text_xs()
                    .text_color(rgb(chrome.text_muted)),
            )
    }

    pub(super) fn render_git_toolbar(&self, team: Option<String>, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .h(px(53.0))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(self.render_repo_title(team).flex_1())
            .child(self.render_mode_toggle(cx))
            .child(self.render_toolbar_actions(cx))
            .child(
                button(chrome, "close-workspace-surface", "Back to Terminal").on_click(
                    cx.listener(|view, _, window, cx| {
                        view.focus_handle.focus(window, cx);
                        view.show_terminal();
                        cx.notify();
                    }),
                ),
            )
    }

    pub(super) fn render_git_running(&self, cx: &mut Context<Self>) -> Option<Div> {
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
                small_button(chrome, "git-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.cancel_git_op();
                        cx.notify();
                    },
                )),
            )
        }))
    }

    pub(super) fn render_git_report(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let report = self.panels.workbench.report.as_ref()?;
        let color = if report.ok {
            chrome.accent_emerald
        } else {
            chrome.accent_red
        };
        let close = stop(button(chrome, "git-report-close", "×")).on_click(cx.listener(
            |view, _, _, cx| {
                view.panels.workbench.report = None;
                cx.notify();
            },
        ));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(note(chrome, "git-report", report.message.clone()).text_color(rgb(color)))
            .child(close);
        let output = (!report.ok && !report.output.is_empty())
            .then(|| report_output(chrome, &report.output));
        Some(
            div()
                .flex()
                .flex_col()
                .bg(tint(color, 0x10))
                .border_b_1()
                .border_color(rgb(chrome.border_subtle))
                .child(header)
                .children(output),
        )
    }

    pub(super) fn render_conflict_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let snapshot = self.panels.workbench.snapshot()?;
        let what = snapshot.in_progress?;
        let text = banner_text(what, snapshot.status.conflicted.len());
        let mut verbs = vec![SequenceVerb::Continue, SequenceVerb::Abort];
        if what.can_skip() {
            verbs.push(SequenceVerb::Skip);
        }
        let mut buttons = div().flex().items_center().gap_2();
        for verb in verbs {
            buttons = buttons.child(self.sequence_button(verb, cx));
        }
        Some(with_hit_target(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_4()
                .py_2()
                .bg(tint(chrome.accent_amber, 0x24))
                .border_b_1()
                .border_color(rgb(chrome.accent_amber))
                .child(banner_message(chrome, text))
                .child(buttons),
            "git-conflict-banner",
        ))
    }

    fn sequence_button(&self, verb: SequenceVerb, cx: &mut Context<Self>) -> AnyElement {
        let chrome = self.workspace_chrome();
        let selector: SharedString = format!("git-seq-{}", verb.label().to_lowercase()).into();
        let color = match verb {
            SequenceVerb::Continue => chrome.accent_emerald,
            SequenceVerb::Abort => chrome.accent_red,
            SequenceVerb::Skip => chrome.text_secondary,
        };
        primary_button(chrome, selector, verb.label(), color)
            .on_click(cx.listener(move |view, _, _, cx| {
                match view.sequence_op(verb) {
                    Ok(op) => view.request_git_op(op, cx),
                    Err(err) => view.state.status_banner = Some(err),
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

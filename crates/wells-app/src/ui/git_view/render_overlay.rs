use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Pixels, Point, SharedString, Stateful,
    anchored, deferred, div, prelude::*, px, rgb, rgba,
};

use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::{mono, note, primary_button, small_button, stop};
use super::{GitField, Pending, PromptKind};
use crate::review::{GitOp, HistoryOp, MenuAction, PrDraft, PushPreview, ResetMode, menu_items};

fn menu_card(chrome: ThemePalette, id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .min_w(px(220.0))
        .py_1()
        .rounded_lg()
        .border_1()
        .border_color(rgb(chrome.border))
        .bg(rgb(chrome.bg_elevated))
        .shadow_lg()
}

fn menu_entry(
    chrome: ThemePalette,
    selector: String,
    label: &'static str,
    danger: bool,
) -> Stateful<Div> {
    let color = if danger {
        chrome.accent_red
    } else {
        chrome.text_primary
    };
    with_hit_target(
        stop(div().id(SharedString::from(selector.clone())))
            .h(px(26.0))
            .px_3()
            .flex()
            .items_center()
            .text_xs()
            .text_color(rgb(color))
            .cursor_pointer()
            .hover(move |r| r.bg(rgb(chrome.bg_hover)))
            .child(label),
        selector,
    )
}

fn floating(at: Point<Pixels>, card: Stateful<Div>) -> AnyElement {
    deferred(
        anchored()
            .position(at)
            .snap_to_window_with_margin(px(8.0))
            .child(card),
    )
    .with_priority(2)
    .into_any_element()
}

fn heading(text: String) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn prompt_text(kind: &PromptKind) -> (String, &'static str) {
    let short = |sha: &str| sha.get(..7).unwrap_or(sha).to_owned();
    match kind {
        PromptKind::Branch { start: Some(start) } => (
            format!("Create a branch at {}", short(start)),
            "Branch name",
        ),
        PromptKind::Branch { start: None } => ("Create a branch at HEAD".to_owned(), "Branch name"),
        PromptKind::Tag { sha } => (format!("Create a tag at {}", short(sha)), "Tag name"),
        PromptKind::Rename { old } => (format!("Rename branch {old}"), "New name"),
    }
}

fn pending_text(pending: &Pending) -> (String, String, bool) {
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
        Pending::Op { op, armed } => op_text(op, *armed),
    }
}

fn op_text(op: &GitOp, armed: bool) -> (String, String, bool) {
    let hard = matches!(
        op,
        GitOp::History(HistoryOp::Reset {
            mode: ResetMode::Hard,
            ..
        })
    );
    let danger = hard
        || matches!(
            op,
            GitOp::Stash { .. }
                | GitOp::History(
                    HistoryOp::DeleteTag { .. }
                        | HistoryOp::DeleteRemoteBranch { .. }
                        | HistoryOp::UseSide { .. }
                )
        );
    let confirm = match (hard, armed) {
        (true, false) => "Reset --hard…".to_owned(),
        (true, true) => "Yes, discard my changes and reset".to_owned(),
        _ => "Confirm".to_owned(),
    };
    (format!("{}?", op.label()), confirm, danger)
}

fn op_detail(pending: &Pending, dirty: bool) -> String {
    match pending {
        Pending::Discard(changes) => changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>().join(", "),
        Pending::DropStash(entry) => entry.message.clone(),
        Pending::Op { op: GitOp::History(op), armed } => match op {
            HistoryOp::Reset { mode: ResetMode::Hard, .. } if *armed => {
                "Last chance: every uncommitted change and every commit after this one on the branch will be lost.".to_owned()
            }
            HistoryOp::Reset { mode: ResetMode::Hard, .. } => {
                "Hard reset throws away uncommitted changes. You will be asked once more.".to_owned()
            }
            HistoryOp::Reset { .. } | HistoryOp::UndoCommit => "The branch moves; the changes stay in your working tree.".to_owned(),
            HistoryOp::CheckoutDetached { .. } if dirty => {
                "You have uncommitted changes; git keeps them only if they don't conflict.".to_owned()
            }
            HistoryOp::CheckoutDetached { .. } => "New commits will not belong to any branch until you create one.".to_owned(),
            HistoryOp::PushTag { .. } | HistoryOp::DeleteRemoteBranch { .. } => "This changes the remote; nothing is forced.".to_owned(),
            HistoryOp::UseSide { .. } => "The other side's changes to this file are dropped.".to_owned(),
            HistoryOp::Rebase { .. } => "Your commits are replayed; conflicts stop the rebase and show the banner.".to_owned(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn push_details(chrome: ThemePalette, preview: &PushPreview) -> Div {
    let count = if preview.more {
        format!("{}+ commits", preview.commits.len())
    } else {
        format!("{} commit(s)", preview.commits.len())
    };
    let mut details = div()
        .flex()
        .flex_col()
        .child(note(chrome, "git-push-command", preview.command_line()).px_0())
        .child(note(chrome, "git-push-count", count).px_0());
    if preview.set_upstream {
        details = details.child(
            note(
                chrome,
                "git-push-upstream",
                format!(
                    "Sets {} as the upstream of {}",
                    preview.target(),
                    preview.branch
                ),
            )
            .px_0(),
        );
    }
    preview.commits.iter().fold(details, |d, c| {
        d.child(mono(c.clone(), chrome.text_secondary))
    })
}

impl WellsAppView {
    fn render_backdrop(&self, cx: &mut Context<Self>) -> Div {
        let close = cx.listener(|view, _, _, cx| {
            let bench = &mut view.panels.workbench;
            bench.menu = None;
            bench.pull_menu = None;
            cx.notify();
        });
        let close_right = cx.listener(|view, _, _, cx| {
            let bench = &mut view.panels.workbench;
            bench.menu = None;
            bench.pull_menu = None;
            cx.notify();
        });
        div()
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, close)
            .on_mouse_down(MouseButton::Right, close_right)
    }

    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chrome = self.workspace_chrome();
        let menu = self.panels.workbench.menu.as_ref()?;
        let mut card = menu_card(chrome, "git-menu");
        for (index, item) in menu_items(&menu.target).into_iter().enumerate() {
            let action = item.action;
            if index > 0
                && matches!(
                    action,
                    MenuAction::CopySha | MenuAction::Compare | MenuAction::StashShow
                )
            {
                card = card.child(div().h(px(1.0)).my_1().bg(rgb(chrome.border_subtle)));
            }
            card = card.child(
                menu_entry(chrome, format!("git-menu-{index}"), item.label, item.danger).on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.run_git_menu_action(action, cx);
                        cx.notify();
                    }),
                ),
            );
        }
        Some(floating(menu.at, with_hit_target(card, "git-menu")))
    }

    fn render_pull_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chrome = self.workspace_chrome();
        let at = self.panels.workbench.pull_menu?;
        let entries: [(&'static str, &'static str, GitOp); 3] = [
            ("git-pull-ff", "Pull (fast-forward only)", GitOp::Pull),
            (
                "git-pull-rebase",
                "Pull (rebase)",
                GitOp::History(HistoryOp::PullRebase),
            ),
            (
                "git-fetch-all",
                "Fetch all remotes",
                GitOp::History(HistoryOp::FetchAll),
            ),
        ];
        let mut card = menu_card(chrome, "git-pull-menu");
        for (selector, label, op) in entries {
            card = card.child(
                menu_entry(chrome, selector.to_owned(), label, false).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.panels.workbench.pull_menu = None;
                        view.request_git_op(op.clone(), cx);
                        cx.notify();
                    },
                )),
            );
        }
        Some(floating(at, card))
    }

    fn modal(&self, id: &'static str, card: Div) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0000_0088))
            .child(with_hit_target(
                stop(div().id(id))
                    .w(px(460.0))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(chrome.border))
                    .bg(rgb(chrome.bg_elevated))
                    .shadow_lg()
                    .child(card),
                id,
            ))
    }

    fn dialog_buttons(
        &self,
        ids: (&'static str, &'static str),
        confirm: (String, u32),
        on_cancel: fn(&mut WellsAppView),
        on_confirm: fn(&mut WellsAppView, &mut Context<WellsAppView>),
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let cancel =
            small_button(chrome, ids.0, "Cancel").on_click(cx.listener(move |view, _, _, cx| {
                on_cancel(view);
                cx.notify();
            }));
        let ok = primary_button(chrome, ids.1, confirm.0, confirm.1).on_click(cx.listener(
            move |view, _, _, cx| {
                on_confirm(view, cx);
                cx.notify();
            },
        ));
        div().flex().justify_end().gap_2().child(cancel).child(ok)
    }

    fn render_prompt(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let prompt = self.panels.workbench.prompt.as_ref()?;
        let (title, placeholder) = prompt_text(&prompt.kind);
        let field = self.text_field(
            GitField::Prompt,
            "git-prompt",
            &prompt.value,
            placeholder,
            cx,
        );
        let buttons = self.dialog_buttons(
            ("git-prompt-cancel", "git-prompt-ok"),
            ("Create".to_owned(), chrome.accent),
            WellsAppView::close_git_prompt,
            WellsAppView::submit_git_prompt,
            cx,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(title))
            .child(field)
            .child(buttons);
        Some(self.modal("git-prompt-dialog", body))
    }

    fn pr_form(&self, draft: &PrDraft, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(note(chrome, "git-pr-command", draft.command_line()).px_0())
            .child(self.text_field(GitField::PrTitle, "git-pr-title", &draft.title, "Title", cx))
            .child(self.text_field(
                GitField::PrBody,
                "git-pr-body",
                &draft.body,
                "Description",
                cx,
            ))
    }

    fn render_pending(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let pending = bench.pending.as_ref()?;
        let dirty = bench.status().is_some_and(|s| !s.is_clean());
        let (title, confirm, danger) = pending_text(pending);
        let color = if danger {
            chrome.accent_red
        } else {
            chrome.accent
        };
        let detail = op_detail(pending, dirty);
        let extra = match pending {
            Pending::Push(preview) => Some(push_details(chrome, preview)),
            Pending::CreatePr(draft) => Some(self.pr_form(draft, cx)),
            _ => None,
        };
        let buttons = self.dialog_buttons(
            ("git-pending-cancel", "git-confirm"),
            (confirm, color),
            WellsAppView::dismiss_git_pending,
            WellsAppView::confirm_git_pending,
            cx,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(title))
            .when(!detail.is_empty(), |b| {
                b.child(note(chrome, "git-pending-detail", detail).px_0())
            })
            .children(extra)
            .child(buttons);
        Some(self.modal("git-pending", body))
    }

    pub(super) fn render_git_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let bench = &self.panels.workbench;
        let mut layers = Vec::new();
        if bench.menu.is_some() || bench.pull_menu.is_some() {
            layers.push(self.render_backdrop(cx).into_any_element());
        }
        layers.extend(self.render_context_menu(cx));
        layers.extend(self.render_pull_menu(cx));
        layers.extend(self.render_prompt(cx).map(IntoElement::into_any_element));
        layers.extend(self.render_pending(cx).map(IntoElement::into_any_element));
        layers
    }
}

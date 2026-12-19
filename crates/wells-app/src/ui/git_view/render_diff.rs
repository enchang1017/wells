use gpui::{Context, Div, Stateful, div, prelude::*, px, rgb};

use super::super::team_workspace::button;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::render::{mono, note, stop};
use crate::review::{GitOp, Hunk, PatchFile, PatchSource};

fn line_color(chrome: ThemePalette, line: &str) -> (u32, Option<u32>) {
    match line.as_bytes().first() {
        Some(b'+') => (chrome.accent_emerald, Some(chrome.bg_hover)),
        Some(b'-') => (chrome.accent_red, Some(chrome.bg_hover)),
        Some(b'\\') => (chrome.text_muted, None),
        _ => (chrome.text_secondary, None),
    }
}

fn display(line: &str) -> String {
    line.trim_end_matches('\r').replace('\t', "    ")
}

impl WellsAppView {
    pub(super) fn render_workbench_diff(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let pane = div()
            .id("git-wb-diff-pane")
            .flex_1()
            .min_w(px(0.0))
            .overflow_y_scroll();
        let Some(diff) = &self.panels.workbench.diff else {
            return pane.child(note(
                chrome,
                "git-wb-diff-note",
                "Select a file to see its diff",
            ));
        };
        let header = note(chrome, "git-wb-diff-header", diff.path.clone())
            .text_color(rgb(chrome.text_primary));
        let pane = pane.child(header);
        match &diff.patch {
            None => pane.child(note(chrome, "git-wb-diff-note", "Loading diff…")),
            Some(Err(err)) => pane.child(note(chrome, "git-wb-diff-note", err.clone())),
            Some(Ok(patch)) if patch.is_empty() => {
                pane.child(note(chrome, "git-wb-diff-note", "No textual changes"))
            }
            Some(Ok(patch)) if patch.binary => {
                pane.child(note(chrome, "git-wb-diff-note", "Binary file"))
            }
            Some(Ok(patch)) => pane.child(self.render_patch(patch, &diff.source, cx)),
        }
    }

    fn render_patch(&self, patch: &PatchFile, source: &PatchSource, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let reverse = match source {
            PatchSource::Unstaged => Some(false),
            PatchSource::Staged => Some(true),
            _ => None,
        };
        let hunks_ok = patch.can_stage_hunks();
        let mut body = with_hit_target(div().flex().flex_col().px_3().pb_3(), "git-wb-diff");
        for (index, hunk) in patch.hunks.iter().enumerate() {
            let action = reverse.filter(|_| hunks_ok).and_then(|reverse| {
                let patch_text = patch.hunk_patch(index)?;
                Some(self.hunk_button(index, reverse, patch_text, cx))
            });
            body = body.child(render_hunk(chrome, hunk, action));
        }
        if patch.hidden_hunks > 0 {
            body = body.child(note(
                chrome,
                "git-wb-diff-more",
                format!(
                    "… {} more hunk(s) — open the file to see everything",
                    patch.hidden_hunks
                ),
            ));
        }
        if reverse.is_some() && !hunks_ok {
            body = body.child(note(
                chrome,
                "git-wb-hunk-note",
                "Stage this file as a whole (hunks need a plain text change)",
            ));
        }
        body
    }

    fn hunk_button(
        &self,
        index: usize,
        reverse: bool,
        patch: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = if reverse {
            "Unstage hunk"
        } else {
            "Stage hunk"
        };
        stop(button(
            self.workspace_chrome(),
            format!("git-hunk-{index}"),
            label,
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            view.request_git_op(
                GitOp::ApplyHunk {
                    patch: patch.clone(),
                    reverse,
                },
                cx,
            );
            cx.notify();
        }))
    }
}

fn render_hunk(chrome: ThemePalette, hunk: &Hunk, action: Option<Stateful<Div>>) -> Div {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .mt_2()
        .child(mono(display(&hunk.header), chrome.accent))
        .children(action);
    let mut block = div().flex().flex_col().child(header);
    for line in &hunk.lines {
        let (color, bg) = line_color(chrome, line);
        block = block.child(mono(display(line), color).when_some(bg, |row, bg| row.bg(rgb(bg))));
    }
    block
}

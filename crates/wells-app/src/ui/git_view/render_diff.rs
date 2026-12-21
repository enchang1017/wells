use std::ops::Range;

use gpui::{AnyElement, Context, Div, Stateful, Window, div, prelude::*, px, rgb, uniform_list};

use super::super::team_workspace::ellipsis;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::{mono, note, small_button, tint};
use super::{DiffMode, DiffSelection};
use crate::review::{
    CellKind, DiffCell, GitOp, PatchFile, PatchSource, SplitRow, UnifiedRow, split_rows,
    unified_rows,
};

const LINE_H: f32 = 20.0;
const NUMBER_W: f32 = 44.0;

enum DiffRow {
    Hunk(usize, String),
    Unified(UnifiedRow),
    Split(SplitRow),
    Note(String),
}

fn flatten(patch: &PatchFile, mode: DiffMode) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    for (index, hunk) in patch.hunks.iter().enumerate() {
        rows.push(DiffRow::Hunk(index, hunk.header.clone()));
        match mode {
            DiffMode::Unified => rows.extend(unified_rows(hunk).into_iter().map(DiffRow::Unified)),
            DiffMode::Split => rows.extend(split_rows(hunk).into_iter().map(DiffRow::Split)),
        }
    }
    if patch.hidden_hunks > 0 {
        rows.push(DiffRow::Note(format!(
            "… {} more hunk(s) not shown",
            patch.hidden_hunks
        )));
    }
    rows
}

fn cell_colors(chrome: ThemePalette, kind: CellKind) -> (u32, Option<gpui::Rgba>) {
    match kind {
        CellKind::Added => (chrome.text_primary, Some(tint(chrome.accent_emerald, 0x24))),
        CellKind::Removed => (chrome.text_primary, Some(tint(chrome.accent_red, 0x24))),
        CellKind::Note => (chrome.text_muted, None),
        CellKind::Context => (chrome.text_secondary, None),
    }
}

fn number(chrome: ThemePalette, value: Option<usize>) -> Div {
    mono(
        value.map_or(String::new(), |n| n.to_string()),
        chrome.text_muted,
    )
    .w(px(NUMBER_W))
    .flex_none()
    .flex()
    .justify_end()
    .pr_2()
}

fn sign(kind: CellKind) -> &'static str {
    match kind {
        CellKind::Added => "+",
        CellKind::Removed => "−",
        _ => " ",
    }
}

fn unified_line(chrome: ThemePalette, row: &UnifiedRow) -> Div {
    let (color, bg) = cell_colors(chrome, row.kind);
    div()
        .w_full()
        .h(px(LINE_H))
        .flex()
        .items_center()
        .when_some(bg, gpui::Styled::bg)
        .child(number(chrome, row.old))
        .child(number(chrome, row.new))
        .child(mono(sign(row.kind), color).w(px(14.0)).flex_none())
        .child(mono(row.text.clone(), color))
}

fn split_half(chrome: ThemePalette, cell: Option<&DiffCell>) -> Div {
    let half = div()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex()
        .items_center()
        .overflow_hidden();
    let Some(cell) = cell else {
        return half.bg(rgb(chrome.bg_surface));
    };
    let (color, bg) = cell_colors(chrome, cell.kind);
    half.when_some(bg, gpui::Styled::bg)
        .child(number(chrome, cell.number))
        .child(mono(cell.text.clone(), color))
}

fn split_line(chrome: ThemePalette, row: &SplitRow) -> Div {
    div()
        .w_full()
        .h(px(LINE_H))
        .flex()
        .child(split_half(chrome, row.left.as_ref()))
        .child(div().w(px(1.0)).h_full().bg(rgb(chrome.border_subtle)))
        .child(split_half(chrome, row.right.as_ref()))
}

impl WellsAppView {
    fn hunk_action(&self, index: usize, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let diff = self.panels.workbench.diff.as_ref()?;
        let reverse = match diff.source {
            PatchSource::Unstaged => false,
            PatchSource::Staged => true,
            _ => return None,
        };
        let patch = diff.patch.as_ref()?.as_ref().ok()?.hunk_patch(index)?;
        let label = if reverse {
            "Unstage hunk"
        } else {
            "Stage hunk"
        };
        Some(
            small_button(self.workspace_chrome(), format!("git-hunk-{index}"), label).on_click(
                cx.listener(move |view, _, _, cx| {
                    view.request_git_op(
                        GitOp::ApplyHunk {
                            patch: patch.clone(),
                            reverse,
                        },
                        cx,
                    );
                    cx.notify();
                }),
            ),
        )
    }

    fn render_diff_row(&self, row: &DiffRow, cx: &mut Context<Self>) -> AnyElement {
        let chrome = self.workspace_chrome();
        match row {
            DiffRow::Hunk(index, header) => div()
                .w_full()
                .h(px(LINE_H))
                .px_2()
                .flex()
                .items_center()
                .justify_between()
                .bg(tint(chrome.accent, 0x14))
                .child(mono(header.clone(), chrome.accent))
                .children(self.hunk_action(*index, cx))
                .into_any_element(),
            DiffRow::Unified(line) => unified_line(chrome, line).into_any_element(),
            DiffRow::Split(line) => split_line(chrome, line).into_any_element(),
            DiffRow::Note(text) => div()
                .w_full()
                .h(px(LINE_H))
                .px_2()
                .child(mono(text.clone(), chrome.text_muted))
                .into_any_element(),
        }
    }

    fn render_diff_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let bench = &self.panels.workbench;
        let Some(Ok(patch)) = bench.diff.as_ref().and_then(|d| d.patch.as_ref()) else {
            return Vec::new();
        };
        let rows = flatten(patch, bench.diff_mode);
        rows.get(range)
            .unwrap_or_default()
            .iter()
            .map(|row| self.render_diff_row(row, cx))
            .collect()
    }

    fn render_git_diff_header(&self, diff: &DiffSelection, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mode = self.panels.workbench.diff_mode;
        let back = match self.panels.workbench.mode {
            super::GitMode::Graph => "← Graph",
            super::GitMode::Changes => "× Close",
        };
        let toggle = |selector: &'static str, label: &'static str, target: DiffMode| {
            small_button(chrome, selector, label)
                .when(mode == target, |b| {
                    b.bg(rgb(chrome.bg_active))
                        .text_color(rgb(chrome.text_primary))
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.panels.workbench.diff_mode = target;
                    cx.notify();
                }))
        };
        div()
            .h(px(36.0))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(
                small_button(chrome, "git-diff-back", back).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.close_git_diff();
                        cx.notify();
                    },
                )),
            )
            .child(
                ellipsis(diff.path.clone())
                    .flex_1()
                    .text_xs()
                    .text_color(rgb(chrome.text_primary)),
            )
            .child(toggle("git-diff-unified", "Unified", DiffMode::Unified))
            .child(toggle("git-diff-split", "Side by side", DiffMode::Split))
    }

    pub(super) fn render_diff_pane(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let Some(diff) = &bench.diff else {
            return div().flex_1();
        };
        let body: AnyElement = match &diff.patch {
            None => note(chrome, "git-wb-diff-note", "Loading diff…").into_any_element(),
            Some(Err(err)) => note(chrome, "git-wb-diff-note", err.clone()).into_any_element(),
            Some(Ok(patch)) if patch.binary => {
                note(chrome, "git-wb-diff-note", "Binary file").into_any_element()
            }
            Some(Ok(patch)) if patch.is_empty() => {
                note(chrome, "git-wb-diff-note", "No textual changes").into_any_element()
            }
            Some(Ok(patch)) => {
                let count = flatten(patch, bench.diff_mode).len();
                with_hit_target(
                    div().flex_1().min_h(px(0.0)).flex().flex_col().child(
                        uniform_list("git-diff-list", count, cx.processor(Self::render_diff_rows))
                            .track_scroll(&bench.diff_scroll)
                            .flex_1()
                            .min_h(px(0.0)),
                    ),
                    "git-wb-diff",
                )
                .into_any_element()
            }
        };
        let hint = matches!(diff.source, PatchSource::Unstaged | PatchSource::Staged)
            && diff.patch.as_ref().is_some_and(|p| {
                p.as_ref()
                    .is_ok_and(|p| !p.can_stage_hunks() && !p.is_empty())
            });
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(self.render_git_diff_header(diff, cx))
            .when(hint, |d| {
                d.child(note(
                    chrome,
                    "git-wb-hunk-note",
                    "Stage this file as a whole (hunks need a plain text change)",
                ))
            })
            .child(body)
    }
}

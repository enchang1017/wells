//! Git panel review rows (F56, ADR-0037): change source, branch tracking, PR/MR and CI,
//! worktrees, and the bounded unified diff of the selected file.

use gpui::{ClipboardItem, Context, Div, MouseButton, div, prelude::*, px, rgb};

use super::team_workspace::button;
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::review::{CiState, DiffLineKind, DiffState, FileDiff};

fn line(selector: &str, text: String, color: u32) -> Div {
    with_hit_target(
        div()
            .px_3()
            .py(px(2.0))
            .text_xs()
            .text_color(rgb(color))
            .child(text),
        selector,
    )
}

fn stop_mouse<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

impl WellsAppView {
    fn review_source_label(&self) -> Option<String> {
        let dir = self.panels.git.dir.as_deref()?;
        let shown = super::space_scope::display_folder(dir);
        let pane = self.state.layout.focused_pane_id();
        Some(match self.state.session_for_pane_scoped(pane) {
            Some(session) => {
                let name = session
                    .name
                    .clone()
                    .unwrap_or_else(|| session.id.as_str().chars().take(8).collect::<String>());
                format!("Session {name} · {shown}")
            }
            None => format!("Space folder · {shown}"),
        })
    }

    pub(super) fn render_review_rows(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut rows = div().flex().flex_col();
        let mut source = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pr_2();
        if let Some(label) = self.review_source_label() {
            source = source.child(line("git-source", label, chrome.text_secondary));
        }
        let full_view = stop_mouse(button(
            chrome,
            "git-open-full-view",
            "Open full Git view ⌘⇧G",
        ))
        .on_click(cx.listener(|view, _, _, cx| {
            view.open_git_view();
            cx.notify();
        }));
        let editor = stop_mouse(button(chrome, "git-open-editor", "Open ⌘⇧E")).on_click(
            cx.listener(|view, _, _, cx| {
                if let Err(err) = view.open_in_editor(None) {
                    view.state.status_banner = Some(err);
                }
                cx.notify();
            }),
        );
        source = source.child(editor);
        rows = rows
            .child(source)
            .child(div().flex().px_1().child(full_view));
        if let Some(branch) = self.review_branch() {
            let text = format!("{} · {}", branch.label(), branch.tracking());
            rows = rows.child(line("git-branch", text, chrome.text_secondary));
        }
        rows = rows.child(self.render_forge_row(&chrome, cx));
        self.render_worktrees(&chrome, rows)
    }

    fn render_forge_row(&self, chrome: &ThemePalette, cx: &mut Context<Self>) -> Div {
        let repo = &self.panels.review.repo;
        let Some(state) = repo.forge.as_ref() else {
            let text = if repo.forge_loading {
                "Checking PR/MR status…"
            } else {
                "PR/MR status appears for git repositories"
            };
            return line("git-pr-note", text.to_owned(), chrome.text_muted);
        };
        let Some(pr) = state.pull_request() else {
            return line("git-pr-note", state.summary(), chrome.text_muted);
        };
        let color = match pr.checks.state() {
            CiState::Passing => chrome.accent_emerald,
            CiState::Failing => chrome.accent_red,
            CiState::Pending => chrome.accent_amber,
            CiState::None => chrome.text_secondary,
        };
        let label = format!("{} ↗", state.summary());
        div().px_1().child(
            stop_mouse(button(*chrome, "git-pr", label).text_color(rgb(color))).on_click(
                cx.listener(|view, _, _, cx| {
                    if let Err(err) = view.open_pull_request() {
                        view.state.status_banner = Some(err);
                    }
                    cx.notify();
                }),
            ),
        )
    }

    fn render_worktrees(&self, chrome: &ThemePalette, mut rows: Div) -> Div {
        let worktrees = &self.panels.review.repo.worktrees;
        if worktrees.len() < 2 {
            return rows;
        }
        let header = format!("{} worktrees", worktrees.len());
        rows = rows.child(line("git-worktrees", header, chrome.text_muted));
        let current = self.panels.git.dir.as_deref().unwrap_or_default();
        for (index, tree) in worktrees.iter().enumerate() {
            let marker = if current.starts_with(tree.path.as_str()) {
                "●"
            } else {
                "○"
            };
            let text = format!(
                "{marker} {} · {}",
                tree.branch_label(),
                super::space_scope::display_folder(&tree.path)
            );
            let selector = format!("git-worktree-{index}");
            rows = rows.child(line(&selector, text, chrome.text_secondary));
        }
        rows
    }

    pub(super) fn render_git_diff(&self, cx: &mut Context<Self>) -> Option<Div> {
        let diff = &self.panels.review.diff;
        let selected = diff.selected.as_ref()?;
        let chrome = self.workspace_chrome();
        let mut body = div()
            .flex()
            .flex_col()
            .mt_1()
            .border_t_1()
            .border_color(rgb(chrome.border_subtle))
            .child(self.render_diff_header(&selected.path, cx));
        let note = |text: String| line("git-diff-note", text, chrome.text_muted);
        body = match &diff.state {
            None => body.child(note("Loading diff…".to_owned())),
            Some(DiffState::NoChanges(path)) => {
                body.child(note(format!("No textual changes in {path}")))
            }
            Some(DiffState::TimedOut(message) | DiffState::Failed(message)) => {
                body.child(note(message.clone()))
            }
            Some(DiffState::Diff(file)) => body.child(render_diff_lines(&chrome, file)),
        };
        Some(body)
    }

    fn render_diff_header(&self, path: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let stats = match &self.panels.review.diff.state {
            Some(DiffState::Diff(file)) if file.binary => " · binary".to_owned(),
            Some(DiffState::Diff(file)) => format!(" · +{} −{}", file.added, file.removed),
            _ => String::new(),
        };
        let base = self.panels.git.dir.clone().unwrap_or_default();
        let full = std::path::PathBuf::from(base)
            .join(path)
            .display()
            .to_string();
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pr_2()
            .child(line(
                "git-diff-header",
                format!("{path}{stats}"),
                chrome.text_primary,
            ))
            .child(self.render_diff_actions(full, cx))
    }
}

impl WellsAppView {
    fn render_diff_actions(&self, full: String, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let open_path = full.clone();
        let open = stop_mouse(button(chrome, "git-diff-open", "Open")).on_click(cx.listener(
            move |view, _, _, cx| {
                if let Err(err) = view.open_in_editor(Some(&open_path)) {
                    view.state.status_banner = Some(err);
                }
                cx.notify();
            },
        ));
        let copy = stop_mouse(button(chrome, "git-diff-copy", "Copy path")).on_click(cx.listener(
            move |view, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                view.state.status_banner = Some(format!("Copied {full}"));
                cx.notify();
            },
        ));
        let close = stop_mouse(button(chrome, "git-diff-close", "×")).on_click(cx.listener(
            |view, _, _, cx| {
                view.close_diff();
                cx.notify();
            },
        ));
        div().flex().flex_row().child(open).child(copy).child(close)
    }
}

fn render_diff_lines(chrome: &ThemePalette, file: &FileDiff) -> Div {
    let mut lines = div().flex().flex_col().px_3().py_1().font_family("Menlo");
    for diff_line in &file.lines {
        let (color, bg) = match diff_line.kind {
            DiffLineKind::Added => (chrome.accent_emerald, Some(chrome.bg_hover)),
            DiffLineKind::Removed => (chrome.accent_red, Some(chrome.bg_hover)),
            DiffLineKind::Hunk => (chrome.accent, None),
            DiffLineKind::Meta => (chrome.text_muted, None),
            DiffLineKind::Context => (chrome.text_secondary, None),
        };
        let row = div()
            .text_xs()
            .text_color(rgb(color))
            .when_some(bg, |row, bg| row.bg(rgb(bg)))
            .child(if diff_line.text.is_empty() {
                " ".to_owned()
            } else {
                diff_line.text.clone()
            });
        lines = lines.child(row);
    }
    if file.hidden() > 0 || !file.complete {
        let more = format!(
            "… {} more lines{} — open the file to see everything",
            file.hidden(),
            if file.complete {
                ""
            } else {
                " (output capped)"
            }
        );
        lines = lines.child(
            div()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child(more),
        );
    }
    with_hit_target(lines, "git-diff-body")
}

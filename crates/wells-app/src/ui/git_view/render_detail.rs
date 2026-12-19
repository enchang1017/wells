use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*,
    px, rgb,
};

use super::super::team_workspace::ellipsis;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::{caption, mono, note, small_button};
use super::{Detail, Loaded};
use crate::review::{ChangeKind, CommitDetail, FileStat, PatchSource};

pub(super) fn kind_color(chrome: ThemePalette, kind: ChangeKind) -> u32 {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => chrome.accent_emerald,
        ChangeKind::Deleted | ChangeKind::Conflicted => chrome.accent_red,
        _ => chrome.accent_amber,
    }
}

fn title(text: String) -> Div {
    div()
        .px_3()
        .pt_3()
        .pb_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn counts(chrome: ThemePalette, file: &FileStat) -> Div {
    match (file.added, file.removed) {
        (Some(a), Some(r)) => div()
            .flex()
            .gap_1()
            .child(mono(format!("+{a}"), chrome.accent_emerald))
            .child(mono(format!("−{r}"), chrome.accent_red)),
        _ => mono("bin", chrome.text_muted),
    }
}

fn body_lines(chrome: ThemePalette, body: &str) -> Div {
    div()
        .px_3()
        .py_2()
        .text_xs()
        .text_color(rgb(chrome.text_secondary))
        .border_b_1()
        .border_color(rgb(chrome.border_subtle))
        .children(body.lines().map(|l| {
            div().child(if l.is_empty() {
                " ".to_owned()
            } else {
                l.to_owned()
            })
        }))
}

fn meta_row(chrome: ThemePalette, label: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .py(px(2.0))
        .child(caption(chrome, label).w(px(64.0)).flex_none().pt(px(1.0)))
        .child(div().flex_1().min_w(px(0.0)).text_xs().child(value))
}

impl WellsAppView {
    fn render_file_row(
        &self,
        index: usize,
        file: &FileStat,
        source: &PatchSource,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("git-file-{index}");
        let pick = (source.clone(), file.change.path.clone());
        let diff = self.panels.workbench.diff.as_ref();
        let selected = diff.is_some_and(|d| d.source == pick.0 && d.path == pick.1);
        let kind = file.change.kind;
        let row = div()
            .id(SharedString::from(selector.clone()))
            .h(px(24.0))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .when(selected, |r| r.bg(rgb(chrome.bg_active)))
            .hover(move |r| r.bg(rgb(chrome.bg_hover)))
            .child(mono(kind.letter().to_string(), kind_color(chrome, kind)).w(px(12.0)))
            .child(ellipsis(file.change.label()).flex_1().text_xs())
            .child(counts(chrome, file).flex_none())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_git_diff(pick.0.clone(), pick.1.clone(), cx);
                cx.notify();
            }));
        with_hit_target(row, selector)
    }

    fn render_file_list(
        &self,
        title: String,
        files: &Loaded<Vec<FileStat>>,
        source: &PatchSource,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let list = div()
            .flex()
            .flex_col()
            .child(caption(chrome, title).px_3().pt_3().pb_1());
        match files {
            None => list.child(note(chrome, "git-files-note", "Loading files…")),
            Some(Err(err)) => list.child(note(chrome, "git-files-note", err.clone())),
            Some(Ok(files)) if files.is_empty() => {
                list.child(note(chrome, "git-files-note", "No file changes"))
            }
            Some(Ok(files)) => files.iter().enumerate().fold(list, |list, (i, f)| {
                list.child(self.render_file_row(i, f, source, cx))
            }),
        }
    }

    fn render_parents(&self, parents: &[String], cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div().flex().flex_wrap().gap_1();
        for (index, parent) in parents.iter().enumerate() {
            let sha = parent.clone();
            let short = parent.get(..7).unwrap_or(parent).to_owned();
            row = row.child(
                small_button(chrome, format!("git-parent-{index}"), short)
                    .font_family("Menlo")
                    .text_color(rgb(chrome.accent))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Err(err) = view.select_git_sha(&sha, cx) {
                            view.state.status_banner = Some(err);
                        }
                        cx.notify();
                    })),
            );
        }
        if parents.is_empty() {
            let root = div().text_color(rgb(chrome.text_muted));
            row = row.child(root.child("none (root commit)"));
        }
        row
    }

    fn render_sha_meta(&self, sha: &str, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let copied = sha.to_owned();
        let copy = small_button(chrome, "git-copy-sha", "Copy").on_click(cx.listener(
            move |view, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                view.state.status_banner = Some("Copied the commit sha".to_owned());
                cx.notify();
            },
        ));
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(mono(sha.to_owned(), chrome.text_secondary).text_size(px(10.5)))
            .child(copy)
    }

    fn render_commit_meta(&self, detail: &CommitDetail, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let author = format!("{} <{}>", detail.author, detail.email);
        div()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(meta_row(chrome, "AUTHOR", author))
            .child(meta_row(chrome, "DATE", detail.date.clone()))
            .child(meta_row(
                chrome,
                "SHA",
                self.render_sha_meta(&detail.sha, cx),
            ))
            .child(meta_row(
                chrome,
                "PARENTS",
                self.render_parents(&detail.parents, cx),
            ))
    }

    fn render_commit_detail(&self, detail: &CommitDetail, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let (subject, body) = detail
            .message
            .split_once('\n')
            .unwrap_or((&detail.message, ""));
        let body = body.trim();
        div()
            .flex()
            .flex_col()
            .child(with_hit_target(
                title(subject.to_owned()),
                "git-detail-subject",
            ))
            .child(self.render_commit_meta(detail, cx))
            .when(!body.is_empty(), |d| d.child(body_lines(chrome, body)))
            .child(self.render_file_list(
                match detail.files.len() {
                    1 => "1 CHANGED FILE".to_owned(),
                    n => format!("{n} CHANGED FILES"),
                },
                &Some(Ok(detail.files.clone())),
                &PatchSource::Commit(detail.sha.clone()),
                cx,
            ))
    }

    fn render_titled_files(
        &self,
        heading: String,
        files: &Loaded<Vec<FileStat>>,
        source: &PatchSource,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .child(title(heading))
            .child(self.render_file_list("CHANGED FILES".to_owned(), files, source, cx))
            .into_any_element()
    }

    fn render_detail_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let chrome = self.workspace_chrome();
        let hint = |text: String| note(chrome, "git-detail-note", text).into_any_element();
        match &self.panels.workbench.detail {
            None => hint("Select a commit, or the WIP row to stage and commit".to_owned()),
            Some(Detail::Wip) => self.render_wip_panel(cx).into_any_element(),
            Some(Detail::Commit { detail, .. }) => match detail {
                None => hint("Loading commit…".to_owned()),
                Some(Err(err)) => hint(err.clone()),
                Some(Ok(detail)) => self.render_commit_detail(detail, cx).into_any_element(),
            },
            Some(Detail::Compare {
                range,
                label,
                files,
            }) => {
                let source = PatchSource::Range(range.clone());
                self.render_titled_files(label.clone(), files, &source, cx)
            }
            Some(Detail::Stash { entry, files }) => {
                let heading = format!("{} · {}", entry.name, entry.message);
                let source = PatchSource::Commit(entry.sha.clone());
                self.render_titled_files(heading, files, &source, cx)
            }
        }
    }

    pub(super) fn render_git_detail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        with_hit_target(
            div()
                .id("git-detail")
                .h_full()
                .overflow_y_scroll()
                .bg(rgb(chrome.bg_surface))
                .border_l_1()
                .border_color(rgb(chrome.border_subtle))
                .child(self.render_detail_body(cx)),
            "git-detail",
        )
    }
}

use std::ops::Range;

use gpui::{
    ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, Stateful,
    Window, div, img, prelude::*, px, rgb, uniform_list,
};

use super::super::team_workspace::ellipsis;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::graph_paint::{NodeKind, ROW_H, graph_cell, graph_width};
use super::model::scope_label;
use super::widgets::{SEARCH_ICON, caption, lane_color, mono, small_button, tint};
use super::{GitField, Handle, LogData};
use crate::review::{LogCommit, LogScope, MenuTarget, RefKind, RefPill, relative_time};

const PILL_MAX: usize = 3;
const GRAPH_MIN_W: f32 = 64.0;
const GRAPH_AUTO_MAX_W: f32 = 240.0;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn pill_style(chrome: ThemePalette, pill: &RefPill, lane: u32) -> (u32, u8, bool) {
    match pill.kind {
        RefKind::Tag => (chrome.accent_gold, 0x26, false),
        RefKind::Head => (chrome.accent, 0x30, true),
        RefKind::Remote => (lane, 0x16, false),
        RefKind::Local => (lane, if pill.current { 0x40 } else { 0x2A }, pill.current),
    }
}

fn pill_text(pill: &RefPill) -> String {
    match pill.kind {
        RefKind::Tag => format!("⌁ {}", pill.name),
        RefKind::Local if pill.current => format!("● {}", pill.name),
        _ => pill.name.clone(),
    }
}

fn menu_target(pill: &RefPill) -> MenuTarget {
    match pill.kind {
        RefKind::Tag => MenuTarget::Tag {
            name: pill.name.clone(),
        },
        kind => MenuTarget::Branch {
            name: pill.name.clone(),
            remote: kind == RefKind::Remote,
            current: pill.current,
        },
    }
}

fn pill_body(chrome: ThemePalette, pill: &RefPill, lane: u32, selector: &str) -> Stateful<Div> {
    let (color, alpha, bold) = pill_style(chrome, pill, lane);
    let text = if pill.kind == RefKind::Remote {
        chrome.text_secondary
    } else {
        chrome.text_primary
    };
    div()
        .id(SharedString::from(selector.to_owned()))
        .flex_none()
        .px(px(6.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .rounded(px(9.0))
        .border_1()
        .border_color(tint(color, 0xB0))
        .bg(tint(color, alpha))
        .text_size(px(10.5))
        .text_color(rgb(text))
        .when(bold, |p| p.font_weight(FontWeight::SEMIBOLD))
        .child(pill_text(pill))
}

const fn node_kind(head: bool, merge: bool) -> NodeKind {
    match (head, merge) {
        (true, _) => NodeKind::Head,
        (false, true) => NodeKind::Merge,
        _ => NodeKind::Commit,
    }
}

fn commit_target(commit: &LogCommit, pills: &[RefPill]) -> MenuTarget {
    MenuTarget::Commit {
        sha: commit.sha.clone(),
        merge: commit.parents.len() > 1,
        branch: pills
            .iter()
            .find(|p| p.current && p.kind == RefKind::Local)
            .map(|p| p.name.clone()),
    }
}

fn muted_cell(chrome: ThemePalette, text: String, width: f32) -> Div {
    ellipsis(text)
        .w(px(width))
        .flex_none()
        .pr_2()
        .text_xs()
        .text_color(rgb(chrome.text_secondary))
}

fn search_count(search: &super::SearchState) -> String {
    let position = |at: usize| {
        search
            .matches
            .iter()
            .position(|m| *m == at)
            .map_or(0, |p| p + 1)
    };
    match (search.current, search.matches.len()) {
        (_, 0) if search.query.trim().is_empty() => String::new(),
        (_, 0) => "no matches".to_owned(),
        (Some(at), n) => format!("{}/{n}", position(at)),
        (None, n) => format!("{n} found"),
    }
}

impl WellsAppView {
    fn render_pill(
        &self,
        row: usize,
        index: usize,
        pill: &RefPill,
        lane: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("git-pill-{row}-{index}");
        let target = menu_target(pill);
        let checkout = (pill.kind != RefKind::Tag && !pill.current).then(|| pill.name.clone());
        let body = pill_body(self.workspace_chrome(), pill, lane, &selector)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.open_git_menu(target.clone(), event.position);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2
                    && let Some(name) = checkout.as_deref()
                {
                    view.switch_to_branch(name, cx);
                    cx.notify();
                }
            }));
        with_hit_target(body, selector)
    }

    fn render_message_cell(
        &self,
        row: usize,
        commit: &LogCommit,
        pills: &[RefPill],
        lane: u32,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let mut cell = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .pr_2();
        for (index, pill) in pills.iter().take(PILL_MAX).enumerate() {
            cell = cell.child(self.render_pill(row, index, pill, lane, cx));
        }
        if pills.len() > PILL_MAX {
            cell = cell.child(caption(chrome, format!("+{}", pills.len() - PILL_MAX)));
        }
        let merge = commit.parents.len() > 1;
        cell.child(
            ellipsis(commit.subject.clone())
                .flex_1()
                .text_xs()
                .text_color(rgb(if merge {
                    chrome.text_secondary
                } else {
                    chrome.text_primary
                })),
        )
    }

    fn row_shell(
        &self,
        row: usize,
        selected: bool,
        hit: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("git-row-{row}");
        let bg = match (selected, hit) {
            (true, _) => Some(rgb(chrome.bg_active)),
            (false, Some(true)) => Some(tint(chrome.accent_amber, 0x38)),
            (false, Some(false)) => Some(tint(chrome.accent_amber, 0x14)),
            (false, None) => None,
        };
        let shell = div()
            .id(SharedString::from(selector.clone()))
            .h(px(ROW_H))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .when_some(bg, gpui::Styled::bg)
            .when(!selected, |r| r.hover(move |r| r.bg(rgb(chrome.bg_hover))))
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                view.focus_handle.focus(window, cx);
                view.panels.workbench.focus = None;
                view.close_git_diff();
                view.select_git_row(row, cx);
                if event.click_count() >= 2 {
                    view.open_git_selection(cx);
                }
                cx.notify();
            }));
        with_hit_target(shell, selector)
    }

    fn render_wip_row(&self, log: &LogData, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let selected = matches!(bench.detail, Some(super::Detail::Wip));
        let (staged, changed) = bench.status().map_or((0, 0), |s| {
            (s.staged.len(), s.unstaged.len() + s.conflicted.len())
        });
        let fill = if selected {
            chrome.bg_active
        } else {
            chrome.bg_canvas
        };
        let graph = log.graph.rows.first().cloned().unwrap_or_default();
        let width = self.git_graph_width(log);
        self.row_shell(0, selected, None, cx)
            .child(graph_cell(graph, NodeKind::Wip, fill, width))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mono("// WIP", chrome.accent_amber))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_secondary))
                            .child(format!("{staged} staged · {changed} changed")),
                    ),
            )
            .child(self.wip_changes_button(cx))
    }

    fn wip_changes_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        with_hit_target(
            small_button(chrome, "git-wip-changes", "Open in Changes →")
                .mr_2()
                .flex_none()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_git_mode(super::GitMode::Changes);
                    cx.notify();
                })),
            "git-wip-changes",
        )
    }

    fn commit_row_state(&self, commit: &LogCommit, index: usize) -> (bool, Option<bool>, bool) {
        let bench = &self.panels.workbench;
        let selected =
            bench.detail.as_ref().and_then(super::Detail::commit_sha) == Some(&commit.sha);
        let hit = bench.search.as_ref().and_then(|s| {
            s.matches
                .contains(&index)
                .then_some(s.current == Some(index))
        });
        let head = bench.snapshot().and_then(|s| s.head.as_deref()) == Some(commit.sha.as_str());
        (selected, hit, head)
    }

    fn render_commit_row(
        &self,
        row: usize,
        log: &LogData,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let Some(commit) = log.commit_at(row) else {
            return div().id(SharedString::from(format!("git-row-{row}")));
        };
        let index = row - usize::from(log.wip);
        let graph = log.graph.rows.get(row).cloned().unwrap_or_default();
        let (selected, hit, head) = self.commit_row_state(commit, index);
        let fill = if selected {
            chrome.bg_active
        } else {
            chrome.bg_canvas
        };
        let lane = lane_color(graph.color);
        let kind = node_kind(head, commit.parents.len() > 1);
        let pills = log.pills.get(index).map(Vec::as_slice).unwrap_or_default();
        let widths = self.panels.workbench.widths;
        let target = commit_target(commit, pills);
        let sha = commit.sha.clone();
        let short = mono(commit.short().to_owned(), chrome.text_muted);
        self.row_shell(row, selected, hit, cx)
            .child(graph_cell(graph, kind, fill, self.git_graph_width(log)))
            .child(self.render_message_cell(row, commit, pills, lane, cx))
            .child(muted_cell(chrome, commit.author.clone(), widths.author))
            .child(muted_cell(
                chrome,
                relative_time(now, commit.time),
                widths.date,
            ))
            .child(short.w(px(widths.sha)).flex_none())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.select_git_commit(sha.clone(), cx);
                    view.open_git_menu(target.clone(), event.position);
                    cx.notify();
                }),
            )
    }

    pub(super) fn git_graph_width(&self, log: &LogData) -> f32 {
        let chosen = self.panels.workbench.widths.graph;
        if chosen > 0.0 {
            return chosen;
        }
        graph_width(log.graph.width.max(1)).clamp(GRAPH_MIN_W, GRAPH_AUTO_MAX_W)
    }

    fn render_graph_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let Some(log) = self.panels.workbench.snapshot().map(|s| s.log.clone()) else {
            return Vec::new();
        };
        let now = now_secs();
        let more = log.more;
        let count = log.row_count();
        range
            .map(|row| match row {
                0 if log.wip => self.render_wip_row(&log, cx),
                row if row == count && more => self.render_load_more(cx),
                row => self.render_commit_row(row, &log, now, cx),
            })
            .collect()
    }

    fn render_load_more(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        div()
            .id("git-log-more-row")
            .h(px(ROW_H))
            .flex()
            .items_center()
            .justify_center()
            .child(
                small_button(chrome, "git-log-more", "Load more commits").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.load_more_log(cx);
                        cx.notify();
                    },
                )),
            )
    }
}

impl WellsAppView {
    fn column_handle(&self, handle: Handle, cx: &mut Context<Self>) -> Stateful<Div> {
        self.splitter(handle, cx)
            .w(px(5.0))
            .h(px(16.0))
            .mx(px(-2.0))
    }

    fn render_columns(&self, log: &LogData, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let widths = self.panels.workbench.widths;
        let head = |text: &'static str| caption(chrome, text);
        div()
            .h(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .bg(rgb(chrome.bg_surface))
            .child(
                head("GRAPH")
                    .pl_3()
                    .w(px(self.git_graph_width(log)))
                    .flex_none(),
            )
            .child(self.column_handle(Handle::Graph, cx))
            .child(head("DESCRIPTION").flex_1().pl_1())
            .child(self.column_handle(Handle::Author, cx))
            .child(head("AUTHOR").w(px(widths.author)).flex_none())
            .child(self.column_handle(Handle::Date, cx))
            .child(head("DATE").w(px(widths.date)).flex_none())
            .child(self.column_handle(Handle::Sha, cx))
            .child(head("SHA").w(px(widths.sha)).flex_none())
    }

    fn render_scope_toggle(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let current = self.panels.workbench.scope;
        let mut toggle = div()
            .flex()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border))
            .p(px(1.0));
        for (scope, selector) in [
            (LogScope::All, "git-scope-all"),
            (LogScope::Current, "git-scope-current"),
        ] {
            let on = scope == current;
            toggle = toggle.child(
                small_button(chrome, selector, scope_label(scope))
                    .border_0()
                    .when(on, |b| {
                        b.bg(rgb(chrome.bg_active))
                            .text_color(rgb(chrome.text_primary))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_git_scope(scope, cx);
                        cx.notify();
                    })),
            );
        }
        toggle
    }

    fn render_search_open(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div().child(
            small_button(chrome, "git-search-open", "Search  ⌘F")
                .child(img(SEARCH_ICON.clone()).size(px(12.0)).ml_1())
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.open_git_search();
                    cx.notify();
                })),
        )
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some(search) = &self.panels.workbench.search else {
            return self.render_search_open(cx);
        };
        let field = self.text_field(
            GitField::Search,
            "git-search",
            &search.query,
            "Message, author or sha",
            cx,
        );
        let step = |selector: &'static str, label: &'static str, forward: bool| {
            small_button(chrome, selector, label).on_click(cx.listener(move |view, _, _, cx| {
                view.step_git_search(forward, cx);
                cx.notify();
            }))
        };
        let close = small_button(chrome, "git-search-close", "×").on_click(cx.listener(
            |view, _, _, cx| {
                view.panels.workbench.search = None;
                view.panels.workbench.focus = None;
                cx.notify();
            },
        ));
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().w(px(220.0)).child(field))
            .child(caption(chrome, search_count(search)).w(px(64.0)))
            .child(step("git-search-prev", "↑", false))
            .child(step("git-search-next", "↓", true))
            .child(close)
    }

    pub(super) fn render_graph_pane(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some(log) = self.panels.workbench.snapshot().map(|s| s.log.clone()) else {
            return div().flex_1();
        };
        let rows = log.row_count() + usize::from(log.more);
        let bar = div()
            .h(px(36.0))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(rgb(chrome.border_subtle))
            .child(self.render_scope_toggle(cx))
            .child(self.render_search_bar(cx));
        let list = uniform_list(
            "git-graph-list",
            rows,
            cx.processor(Self::render_graph_rows),
        )
        .track_scroll(&self.panels.workbench.list_scroll)
        .flex_1()
        .min_h(px(0.0));
        let body = if rows == 0 {
            div().flex_1().child(super::widgets::note(
                chrome,
                "git-log-empty",
                "No commits yet",
            ))
        } else {
            with_hit_target(
                div().flex_1().min_h(px(0.0)).flex().flex_col().child(list),
                "git-graph",
            )
        };
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(bar)
            .child(self.render_columns(&log, cx))
            .child(body)
    }
}

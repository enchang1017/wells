use gpui::{
    ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, Stateful, div,
    prelude::*, px, rgb,
};

use super::super::team_workspace::ellipsis;
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::widgets::caption;
use super::{GitField, Section, Snapshot};
use crate::review::{BranchRef, MenuTarget, parse_track, split_remote_ref};

#[derive(Clone)]
struct Item {
    selector: String,
    label: String,
    badge: String,
    current: bool,
    sha: Option<String>,
    checkout: Option<String>,
    menu: Option<MenuTarget>,
    stash: Option<usize>,
}

impl Item {
    fn new(selector: String, label: String) -> Self {
        Self {
            selector,
            label,
            badge: String::new(),
            current: false,
            sha: None,
            checkout: None,
            menu: None,
            stash: None,
        }
    }
}

const fn section_title(section: Section) -> &'static str {
    match section {
        Section::Local => "LOCAL",
        Section::Remote => "REMOTE",
        Section::Tags => "TAGS",
        Section::Stashes => "STASHES",
        Section::Worktrees => "WORKTREES",
    }
}

const fn section_id(section: Section) -> &'static str {
    match section {
        Section::Local => "git-sec-local",
        Section::Remote => "git-sec-remote",
        Section::Tags => "git-sec-tags",
        Section::Stashes => "git-sec-stashes",
        Section::Worktrees => "git-sec-worktrees",
    }
}

fn branch_item(index: usize, branch: &BranchRef) -> Item {
    let (ahead, behind) = parse_track(&branch.track);
    let badge = [(ahead, "↑"), (behind, "↓")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, arrow)| format!("{arrow}{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let prefix = if branch.remote { "remote" } else { "local" };
    Item {
        badge,
        current: branch.current,
        sha: Some(branch.sha.clone()),
        checkout: (!branch.current).then(|| branch.name.clone()),
        menu: Some(MenuTarget::Branch {
            name: branch.name.clone(),
            remote: branch.remote,
            current: branch.current,
        }),
        ..Item::new(format!("git-side-{prefix}-{index}"), branch.name.clone())
    }
}

fn matches(filter: &str, text: &str) -> bool {
    filter.is_empty() || text.to_lowercase().contains(filter)
}

fn local_items(snapshot: &Snapshot, filter: &str) -> Vec<Item> {
    snapshot
        .branches
        .iter()
        .filter(|b| !b.remote)
        .enumerate()
        .filter(|(_, b)| matches(filter, &b.name))
        .map(|(i, b)| branch_item(i, b))
        .collect()
}

fn remote_items(snapshot: &Snapshot, filter: &str) -> Vec<(String, Vec<Item>)> {
    let mut groups: Vec<(String, Vec<Item>)> = Vec::new();
    let remotes = snapshot.branches.iter().filter(|b| b.remote).enumerate();
    for (index, branch) in remotes.filter(|(_, b)| matches(filter, &b.name)) {
        let (remote, short) = split_remote_ref(&branch.name, &snapshot.remotes)
            .map_or(("other", branch.name.as_str()), |(r, s)| (r, s));
        let mut item = branch_item(index, branch);
        item.label = short.to_owned();
        match groups.iter_mut().find(|(name, _)| name == remote) {
            Some((_, items)) => items.push(item),
            None => groups.push((remote.to_owned(), vec![item])),
        }
    }
    groups
}

fn tag_items(snapshot: &Snapshot, filter: &str) -> Vec<Item> {
    snapshot
        .tags
        .iter()
        .enumerate()
        .filter(|(_, t)| matches(filter, &t.name))
        .map(|(i, tag)| Item {
            sha: Some(tag.sha.clone()),
            menu: Some(MenuTarget::Tag {
                name: tag.name.clone(),
            }),
            ..Item::new(format!("git-side-tag-{i}"), tag.name.clone())
        })
        .collect()
}

fn stash_items(snapshot: &Snapshot, filter: &str) -> Vec<Item> {
    snapshot
        .stashes
        .iter()
        .enumerate()
        .filter(|(_, s)| matches(filter, &s.message))
        .map(|(i, entry)| Item {
            badge: entry.name.clone(),
            sha: Some(entry.base.clone()).filter(|b| !b.is_empty()),
            menu: Some(MenuTarget::Stash { index: entry.index }),
            stash: Some(entry.index),
            ..Item::new(format!("git-side-stash-{i}"), entry.message.clone())
        })
        .collect()
}

fn worktree_items(snapshot: &Snapshot, filter: &str) -> Vec<Item> {
    snapshot
        .worktrees
        .iter()
        .enumerate()
        .filter(|(_, w)| matches(filter, &w.path) || matches(filter, &w.branch_label()))
        .map(|(i, tree)| {
            let name = std::path::Path::new(&tree.path)
                .file_name()
                .map_or(tree.path.clone(), |n| n.to_string_lossy().into_owned());
            let sha = tree.branch.as_ref().and_then(|b| {
                snapshot
                    .branches
                    .iter()
                    .find(|r| !r.remote && r.name == *b)
                    .map(|r| r.sha.clone())
            });
            Item {
                badge: tree.branch_label(),
                current: tree.path == snapshot.root,
                sha,
                ..Item::new(format!("git-side-wt-{i}"), name)
            }
        })
        .collect()
}

fn side_row(chrome: ThemePalette, item: &Item) -> Stateful<Div> {
    let color = if item.current {
        chrome.accent
    } else {
        chrome.text_primary
    };
    let marker = div()
        .w(px(8.0))
        .flex_none()
        .text_color(rgb(chrome.accent))
        .text_size(px(8.0))
        .child(if item.current { "●" } else { "" });
    let label = ellipsis(item.label.clone())
        .flex_1()
        .text_xs()
        .text_color(rgb(color))
        .when(item.current, |l| l.font_weight(FontWeight::SEMIBOLD));
    let badge = div()
        .flex_none()
        .text_size(px(10.5))
        .text_color(rgb(chrome.text_muted))
        .child(item.badge.clone());
    div()
        .id(SharedString::from(item.selector.clone()))
        .h(px(24.0))
        .pl(px(22.0))
        .pr_2()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .rounded_md()
        .hover(move |r| r.bg(rgb(chrome.bg_hover)))
        .child(marker)
        .child(label)
        .child(badge)
}

impl WellsAppView {
    fn render_side_item(&self, item: Item, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let row = side_row(chrome, &item);
        let Item {
            selector,
            sha,
            checkout,
            menu,
            stash,
            ..
        } = item;
        let row = row
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                let clicks = event.click_count();
                view.side_item_clicked(sha.as_deref(), stash, checkout.as_deref(), clicks, cx);
                cx.notify();
            }))
            .when_some(menu, |row, target| {
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        view.open_git_menu(target.clone(), event.position);
                        cx.notify();
                    }),
                )
            });
        with_hit_target(row, selector)
    }

    fn side_item_clicked(
        &mut self,
        sha: Option<&str>,
        stash: Option<usize>,
        checkout: Option<&str>,
        clicks: usize,
        cx: &mut Context<Self>,
    ) {
        self.panels.workbench.focus = None;
        if clicks >= 2
            && let Some(name) = checkout
        {
            self.switch_to_branch(name, cx);
            return;
        }
        if let Some(sha) = sha {
            let _ = self.select_git_sha(sha, cx);
        }
        let entry = stash.and_then(|i| {
            self.panels
                .workbench
                .snapshot()?
                .stashes
                .iter()
                .find(|e| e.index == i)
                .cloned()
        });
        if let Some(entry) = entry {
            self.open_git_stash(entry, cx);
        }
    }

    fn render_git_section(
        &self,
        section: Section,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let collapsed = self.panels.workbench.collapsed.contains(&section);
        let id = section_id(section);
        with_hit_target(
            div()
                .id(id)
                .h(px(26.0))
                .px_2()
                .mt_1()
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .child(caption(chrome, if collapsed { "▸" } else { "▾" }).w(px(12.0)))
                .child(caption(chrome, section_title(section)).flex_1())
                .child(caption(chrome, count.to_string()))
                .on_click(cx.listener(move |view, _, _, cx| {
                    let set = &mut view.panels.workbench.collapsed;
                    if !set.remove(&section) {
                        set.insert(section);
                    }
                    cx.notify();
                })),
            id,
        )
    }

    fn push_section(
        &self,
        list: Div,
        section: Section,
        items: Vec<Item>,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = !self.panels.workbench.collapsed.contains(&section);
        let list = list.child(self.render_git_section(section, items.len(), cx));
        if !open {
            return list;
        }
        items.into_iter().fold(list, |list, item| {
            list.child(self.render_side_item(item, cx))
        })
    }

    fn push_remotes(
        &self,
        list: Div,
        groups: Vec<(String, Vec<Item>)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let count = groups.iter().map(|(_, items)| items.len()).sum();
        let mut list = list.child(self.render_git_section(Section::Remote, count, cx));
        if self.panels.workbench.collapsed.contains(&Section::Remote) {
            return list;
        }
        for (remote, items) in groups {
            list = list.child(
                div()
                    .pl(px(14.0))
                    .py(px(2.0))
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(format!("☁ {remote}")),
            );
            for item in items {
                list = list.child(self.render_side_item(item, cx));
            }
        }
        list
    }

    pub(super) fn render_git_sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let bench = &self.panels.workbench;
        let filter = bench.filter.trim().to_lowercase();
        let mut list = div().flex().flex_col().pb_3();
        if let Some(snapshot) = bench.snapshot() {
            list = self.push_section(list, Section::Local, local_items(snapshot, &filter), cx);
            list = self.push_remotes(list, remote_items(snapshot, &filter), cx);
            list = self.push_section(list, Section::Tags, tag_items(snapshot, &filter), cx);
            list = self.push_section(list, Section::Stashes, stash_items(snapshot, &filter), cx);
            list = self.push_section(
                list,
                Section::Worktrees,
                worktree_items(snapshot, &filter),
                cx,
            );
        }
        with_hit_target(div(), "git-sidebar")
            .id("git-sidebar")
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(chrome.bg_surface))
            .border_r_1()
            .border_color(rgb(chrome.border_subtle))
            .child(div().p_2().child(self.text_field(
                GitField::Filter,
                "git-filter",
                &bench.filter,
                "Filter refs…",
                cx,
            )))
            .child(
                div()
                    .id("git-sidebar-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(list),
            )
    }
}

//! Pure three-way merge of shared layouts at Space and tab granularity (ADR-0030).
//!
//! Rules: their changes win when both sides edited the same field, my additions are added,
//! my deletions apply only to items they left untouched, and a session I mounted that the
//! other side never removed is re-homed into a new tab instead of being dropped.

use std::collections::HashSet;

use crate::layout::{PaneId, SplitNode, WorkspaceLayout};
use crate::shared_layout::{SharedLayout, SharedSpace, SharedTab};

/// Source of fresh tab and pane ids for re-homed sessions.
pub trait IdSource {
    /// Allocates an unused tab id.
    fn next_tab_id(&mut self) -> u64;
    /// Allocates an unused pane id.
    fn next_pane_id(&mut self) -> PaneId;
}

impl IdSource for WorkspaceLayout {
    fn next_tab_id(&mut self) -> u64 {
        self.alloc_tab_id()
    }

    fn next_pane_id(&mut self) -> PaneId {
        self.alloc_pane_id()
    }
}

/// Result of [`merge_layouts`].
#[derive(Debug, Clone, PartialEq)]
pub struct MergeOutcome {
    /// Merged layout to store and apply.
    pub layout: SharedLayout,
    /// Sessions that were moved into new tabs to avoid losing them.
    pub rehomed_sessions: Vec<String>,
}

/// Merges `mine` and `theirs`, both derived from `base` (`None` when the common ancestor is
/// unknown, e.g. on first contact with an existing daemon document).
pub fn merge_layouts(
    base: Option<&SharedLayout>,
    mine: &SharedLayout,
    theirs: &SharedLayout,
    ids: &mut dyn IdSource,
) -> MergeOutcome {
    let mut spaces = merge_space_list(base, mine, theirs);
    if let Some(base) = base {
        let order = Orders::of(&base.spaces, &mine.spaces, &theirs.spaces, |s| s.id.clone());
        spaces = order.apply(spaces, |s| s.id.clone());
    }
    dedupe_tabs(&mut spaces);
    let mut layout = SharedLayout {
        spaces,
        extra: theirs.extra.clone(),
    };
    let rehomed_sessions = rehome_lost_sessions(base, mine, theirs, &mut layout, ids);
    MergeOutcome {
        layout,
        rehomed_sessions,
    }
}

fn merge_space_list(
    base: Option<&SharedLayout>,
    mine: &SharedLayout,
    theirs: &SharedLayout,
) -> Vec<SharedSpace> {
    let mut spaces = Vec::new();
    for their_space in &theirs.spaces {
        let base_space = base.and_then(|b| find_space(&b.spaces, their_space));
        match find_space(&mine.spaces, their_space) {
            Some(my_space) => spaces.push(merge_space(
                base.is_some(),
                base_space,
                my_space,
                their_space,
            )),
            None if base_space.is_some_and(|b| b == their_space) => {}
            None => spaces.push(their_space.clone()),
        }
    }
    for my_space in &mine.spaces {
        if find_space(&theirs.spaces, my_space).is_some() {
            continue;
        }
        let keep = match base {
            Some(base) => find_space(&base.spaces, my_space).is_none_or(|b| b != my_space),
            None => !my_space.session_ids().is_empty(),
        };
        if keep {
            spaces.push(my_space.clone());
        }
    }
    spaces
}

fn merge_space(
    base_known: bool,
    base: Option<&SharedSpace>,
    mine: &SharedSpace,
    theirs: &SharedSpace,
) -> SharedSpace {
    let tabs = merge_tab_list(
        base_known,
        base.map(|b| b.tabs.as_slice()),
        &mine.tabs,
        &theirs.tabs,
    );
    let tabs = match base {
        Some(base) => {
            Orders::of(&base.tabs, &mine.tabs, &theirs.tabs, |t| t.id).apply(tabs, |t| t.id)
        }
        None => tabs,
    };
    SharedSpace {
        id: theirs.id.clone(),
        name: pick(base.map(|b| &b.name), &mine.name, &theirs.name),
        machine: pick(base.map(|b| &b.machine), &mine.machine, &theirs.machine),
        default_cwd: pick(
            base.map(|b| &b.default_cwd),
            &mine.default_cwd,
            &theirs.default_cwd,
        ),
        tabs,
    }
}

fn merge_tab_list(
    base_known: bool,
    base: Option<&[SharedTab]>,
    mine: &[SharedTab],
    theirs: &[SharedTab],
) -> Vec<SharedTab> {
    let mut tabs = Vec::new();
    for their_tab in theirs {
        let base_tab = base.and_then(|b| find_tab(b, their_tab.id));
        match find_tab(mine, their_tab.id) {
            Some(my_tab) => tabs.push(merge_tab(base_tab, my_tab, their_tab)),
            None if base_tab.is_some_and(|b| b == their_tab) => {}
            None => tabs.push(their_tab.clone()),
        }
    }
    for (index, my_tab) in mine.iter().enumerate() {
        if find_tab(theirs, my_tab.id).is_some() {
            continue;
        }
        let keep = if base_known {
            base.and_then(|b| find_tab(b, my_tab.id))
                .is_none_or(|b| b != my_tab)
        } else {
            !my_tab.session_ids().is_empty()
        };
        if keep {
            let after = index.checked_sub(1).map(|prev| mine[prev].id);
            insert_after(&mut tabs, after, my_tab.clone());
        }
    }
    tabs
}

fn merge_tab(base: Option<&SharedTab>, mine: &SharedTab, theirs: &SharedTab) -> SharedTab {
    if mine == theirs {
        return theirs.clone();
    }
    SharedTab {
        id: theirs.id,
        title: pick(base.map(|b| &b.title), &mine.title, &theirs.title),
        pinned: pick(base.map(|b| &b.pinned), &mine.pinned, &theirs.pinned),
        root: pick(base.map(|b| &b.root), &mine.root, &theirs.root),
        tool: pick(base.map(|b| &b.tool), &mine.tool, &theirs.tool),
    }
}

fn pick<T: Clone + PartialEq>(base: Option<&T>, mine: &T, theirs: &T) -> T {
    match base {
        Some(base) if base == theirs => mine.clone(),
        _ => theirs.clone(),
    }
}

fn insert_after(tabs: &mut Vec<SharedTab>, after: Option<u64>, tab: SharedTab) {
    let position = match after {
        None => 0,
        Some(prev) => match tabs.iter().position(|t| t.id == prev) {
            Some(index) => index + 1,
            None => tabs.len(),
        },
    };
    tabs.insert(position, tab);
}

struct Orders<K> {
    base: Vec<K>,
    mine: Vec<K>,
    theirs: Vec<K>,
}

impl<K: PartialEq> Orders<K> {
    fn of<T>(base: &[T], mine: &[T], theirs: &[T], key: impl Fn(&T) -> K) -> Self {
        Self {
            base: base.iter().map(&key).collect(),
            mine: mine.iter().map(&key).collect(),
            theirs: theirs.iter().map(&key).collect(),
        }
    }

    fn apply<T>(&self, items: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
        if self.mine == self.base || self.theirs != self.base {
            return items;
        }
        let mut ranked: Vec<(usize, usize, T)> = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let k = key(&item);
                let rank = self.mine.iter().position(|m| *m == k).unwrap_or(usize::MAX);
                (rank, index, item)
            })
            .collect();
        ranked.sort_by_key(|(rank, index, _)| (*rank, *index));
        ranked.into_iter().map(|(_, _, item)| item).collect()
    }
}

fn dedupe_tabs(spaces: &mut [SharedSpace]) {
    let mut seen = HashSet::new();
    for space in spaces.iter_mut() {
        space.tabs.retain(|tab| seen.insert(tab.id));
    }
}

fn rehome_lost_sessions(
    base: Option<&SharedLayout>,
    mine: &SharedLayout,
    theirs: &SharedLayout,
    merged: &mut SharedLayout,
    ids: &mut dyn IdSource,
) -> Vec<String> {
    let present = merged.session_ids();
    let their_sessions = theirs.session_ids();
    let base_sessions = base.map(SharedLayout::session_ids).unwrap_or_default();
    let mut rehomed = Vec::new();
    for my_space in &mine.spaces {
        for session in my_space.session_ids() {
            let removed_by_them =
                base_sessions.contains(&session) && !their_sessions.contains(&session);
            if present.contains(&session) || removed_by_them || rehomed.contains(&session) {
                continue;
            }
            let tab = SharedTab {
                id: ids.next_tab_id(),
                title: None,
                pinned: false,
                root: SplitNode::Leaf {
                    pane_id: ids.next_pane_id(),
                    session_id: Some(session.clone()),
                },
                tool: None,
            };
            target_space(merged, my_space).tabs.push(tab);
            rehomed.push(session);
        }
    }
    rehomed
}

fn target_space<'a>(merged: &'a mut SharedLayout, origin: &SharedSpace) -> &'a mut SharedSpace {
    let index = merged.spaces.iter().position(|s| s.id == origin.id);
    match index {
        Some(index) => &mut merged.spaces[index],
        None => {
            let mut space = origin.clone();
            space.tabs.clear();
            merged.spaces.push(space);
            let last = merged.spaces.len() - 1;
            &mut merged.spaces[last]
        }
    }
}

fn find_space<'a>(spaces: &'a [SharedSpace], probe: &SharedSpace) -> Option<&'a SharedSpace> {
    spaces.iter().find(|s| s.id == probe.id)
}

fn find_tab(tabs: &[SharedTab], id: u64) -> Option<&SharedTab> {
    tabs.iter().find(|t| t.id == id)
}

#[cfg(test)]
#[path = "layout_merge_tests.rs"]
mod tests;

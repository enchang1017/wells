use super::*;
use crate::layout::{SpaceId, SplitAxis};

struct Ids(u64);

impl IdSource for Ids {
    fn next_tab_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }

    fn next_pane_id(&mut self) -> PaneId {
        self.0 += 1;
        PaneId(self.0)
    }
}

fn leaf(pane: u64, session: Option<&str>) -> SplitNode {
    SplitNode::Leaf {
        pane_id: PaneId(pane),
        session_id: session.map(str::to_owned),
    }
}

fn tab(id: u64, pane: u64, session: Option<&str>) -> SharedTab {
    SharedTab {
        id,
        title: None,
        pinned: false,
        root: leaf(pane, session),
        tool: None,
    }
}

fn space(id: &str, tabs: Vec<SharedTab>) -> SharedSpace {
    SharedSpace {
        id: SpaceId::new(id),
        name: String::new(),
        machine: None,
        default_cwd: None,
        tabs,
    }
}

fn layout(spaces: Vec<SharedSpace>) -> SharedLayout {
    SharedLayout {
        spaces,
        extra: Default::default(),
    }
}

fn base() -> SharedLayout {
    layout(vec![space(
        "space-1",
        vec![tab(1, 1, Some("s-1")), tab(2, 2, Some("s-2"))],
    )])
}

fn merge(base: Option<&SharedLayout>, mine: &SharedLayout, theirs: &SharedLayout) -> MergeOutcome {
    merge_layouts(base, mine, theirs, &mut Ids(1000))
}

fn tab_ids(layout: &SharedLayout, space: usize) -> Vec<u64> {
    layout.spaces[space].tabs.iter().map(|t| t.id).collect()
}

#[test]
fn unchanged_sides_are_identity() {
    let b = base();
    let out = merge(Some(&b), &b, &b);
    assert_eq!(out.layout, b);
    assert!(out.rehomed_sessions.is_empty());
}

#[test]
fn concurrent_new_tabs_from_both_sides_survive() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs.push(tab(10, 10, Some("s-mine")));
    let mut theirs = b.clone();
    theirs.spaces[0].tabs.push(tab(20, 20, Some("s-theirs")));
    let out = merge(Some(&b), &mine, &theirs);
    let ids = tab_ids(&out.layout, 0);
    assert!(ids.contains(&10) && ids.contains(&20), "{ids:?}");
    assert!(out.rehomed_sessions.is_empty());
}

#[test]
fn concurrent_new_spaces_from_both_sides_survive() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces.push(space("space-a", vec![tab(30, 30, None)]));
    let mut theirs = b.clone();
    theirs
        .spaces
        .push(space("space-b", vec![tab(40, 40, None)]));
    let out = merge(Some(&b), &mine, &theirs);
    let ids: Vec<&str> = out.layout.spaces.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["space-1", "space-b", "space-a"]);
}

#[test]
fn my_deletion_applies_when_they_left_the_tab_untouched() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs.retain(|t| t.id != 2);
    let out = merge(Some(&b), &mine, &b);
    assert_eq!(tab_ids(&out.layout, 0), vec![1]);
    assert!(out.rehomed_sessions.is_empty());
}

#[test]
fn my_deletion_loses_to_their_edit_of_the_same_tab() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs.retain(|t| t.id != 2);
    let mut theirs = b.clone();
    theirs.spaces[0].tabs[1].title = Some("theirs".into());
    let out = merge(Some(&b), &mine, &theirs);
    assert_eq!(tab_ids(&out.layout, 0), vec![1, 2]);
    assert_eq!(
        out.layout.spaces[0].tabs[1].title.as_deref(),
        Some("theirs")
    );
}

#[test]
fn their_deletion_applies_unless_i_edited_the_tab() {
    let b = base();
    let mut theirs = b.clone();
    theirs.spaces[0].tabs.retain(|t| t.id != 2);
    let out = merge(Some(&b), &b, &theirs);
    assert_eq!(tab_ids(&out.layout, 0), vec![1]);
    assert!(
        out.rehomed_sessions.is_empty(),
        "they closed s-2 on purpose"
    );

    let mut mine = b.clone();
    mine.spaces[0].tabs[1].pinned = true;
    let out = merge(Some(&b), &mine, &theirs);
    assert_eq!(tab_ids(&out.layout, 0), vec![1, 2]);
}

#[test]
fn renames_merge_field_by_field_and_theirs_wins_on_true_conflict() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].name = "mine-space".into();
    mine.spaces[0].tabs[0].title = Some("mine".into());
    let mut theirs = b.clone();
    theirs.spaces[0].default_cwd = Some("/repo".into());
    theirs.spaces[0].tabs[0].title = Some("theirs".into());
    let out = merge(Some(&b), &mine, &theirs);
    let merged = &out.layout.spaces[0];
    assert_eq!(merged.name, "mine-space");
    assert_eq!(merged.default_cwd.as_deref(), Some("/repo"));
    assert_eq!(merged.tabs[0].title.as_deref(), Some("theirs"));
}

#[test]
fn same_tab_split_conflict_prefers_theirs_and_rehomes_my_new_session() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs[0]
        .root
        .split_leaf(PaneId(1), SplitAxis::Horizontal, PaneId(50));
    mine.spaces[0].tabs[0]
        .root
        .set_session_for_pane(PaneId(50), Some("s-mine".into()));
    let mut theirs = b.clone();
    theirs.spaces[0].tabs[0]
        .root
        .split_leaf(PaneId(1), SplitAxis::Vertical, PaneId(60));
    let out = merge(Some(&b), &mine, &theirs);
    let merged = &out.layout.spaces[0];
    assert!(merged.tabs[0].root.contains_pane(PaneId(60)));
    assert!(!merged.tabs[0].root.contains_pane(PaneId(50)));
    assert_eq!(out.rehomed_sessions, vec!["s-mine".to_owned()]);
    let rehomed = merged.tabs.last().expect("rehome tab");
    assert_eq!(rehomed.session_ids(), vec!["s-mine".to_owned()]);
    assert!(rehomed.id > 1000, "rehome tab uses fresh ids");
}

#[test]
fn session_survives_when_they_delete_the_space_i_added_it_to() {
    let mut b = base();
    b.spaces.push(space("space-2", vec![tab(5, 5, None)]));
    let mut mine = b.clone();
    mine.spaces[1].tabs[0]
        .root
        .set_session_for_pane(PaneId(5), Some("s-new".into()));
    let mut theirs = b.clone();
    theirs.spaces.truncate(1);
    let out = merge(Some(&b), &mine, &theirs);
    assert_eq!(out.layout.spaces.len(), 2, "my edited space is kept");
    assert!(out.layout.session_ids().contains("s-new"));
}

#[test]
fn my_reorder_applies_when_they_kept_the_order() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs.reverse();
    let out = merge(Some(&b), &mine, &b);
    assert_eq!(tab_ids(&out.layout, 0), vec![2, 1]);

    let mut theirs = b.clone();
    theirs.spaces[0].tabs.push(tab(7, 7, None));
    let out = merge(Some(&b), &mine, &theirs);
    assert_eq!(tab_ids(&out.layout, 0), vec![1, 2, 7], "their order wins");
}

#[test]
fn my_new_tab_is_inserted_after_its_predecessor() {
    let b = base();
    let mut mine = b.clone();
    mine.spaces[0].tabs.insert(1, tab(9, 9, None));
    let out = merge(Some(&b), &mine, &b);
    assert_eq!(tab_ids(&out.layout, 0), vec![1, 9, 2]);
}

#[test]
fn moved_tab_is_not_duplicated() {
    let mut b = base();
    b.spaces.push(space("space-2", vec![tab(5, 5, None)]));
    let mut mine = b.clone();
    let moved = mine.spaces[0].tabs.remove(1);
    mine.spaces[1].tabs.push(moved);
    let out = merge(Some(&b), &mine, &b);
    assert_eq!(tab_ids(&out.layout, 0), vec![1]);
    assert_eq!(tab_ids(&out.layout, 1), vec![5, 2]);
}

#[test]
fn tab_moved_by_both_sides_is_kept_once() {
    let mut b = base();
    b.spaces.push(space("space-2", vec![tab(5, 5, None)]));
    b.spaces.push(space("space-3", vec![tab(6, 6, None)]));
    let mut mine = b.clone();
    let moved = mine.spaces[0].tabs.remove(1);
    mine.spaces[1].tabs.push(moved);
    let mut theirs = b.clone();
    let moved = theirs.spaces[0].tabs.remove(1);
    theirs.spaces[2].tabs.push(moved);
    let out = merge(Some(&b), &mine, &theirs);
    let count = out
        .layout
        .spaces
        .iter()
        .flat_map(|s| s.tabs.iter())
        .filter(|t| t.id == 2)
        .count();
    assert_eq!(count, 1);
    assert!(out.layout.session_ids().contains("s-2"));
}

#[test]
fn unknown_base_adopts_theirs_and_keeps_only_my_session_bearing_items() {
    let theirs = base();
    let mine = layout(vec![
        space("space-1", vec![tab(1, 1, None), tab(70, 70, None)]),
        space("space-x", vec![tab(71, 71, Some("s-x"))]),
        space("space-empty", vec![tab(72, 72, None)]),
    ]);
    let out = merge(None, &mine, &theirs);
    let ids: Vec<&str> = out.layout.spaces.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["space-1", "space-x"]);
    assert_eq!(tab_ids(&out.layout, 0), vec![1, 2]);
    assert_eq!(out.layout.spaces[0].tabs[0], theirs.spaces[0].tabs[0]);
}

#[test]
fn unknown_base_rehomes_sessions_missing_from_theirs() {
    let theirs = base();
    let mine = layout(vec![space("space-1", vec![tab(1, 1, Some("s-local"))])]);
    let out = merge(None, &mine, &theirs);
    assert_eq!(out.rehomed_sessions, vec!["s-local".to_owned()]);
    assert!(out.layout.session_ids().contains("s-1"));
}

#[test]
fn their_unknown_extra_fields_are_preserved() {
    let b = base();
    let mut theirs = b.clone();
    theirs.extra.insert("future".into(), serde_json::json!(1));
    let out = merge(Some(&b), &b, &theirs);
    assert_eq!(out.layout.extra.get("future"), Some(&serde_json::json!(1)));
}

use super::ToolKind;
use crate::layout::{ClosePaneOutcome, WorkspaceLayout, WorkspaceTab};
use crate::shared_layout::{SharedLayout, SharedTab};

const OLD_TAB: &str = r#"{"id":7,"title":"Build","pinned":false,"root":{"kind":"leaf","pane_id":3,"session_id":"s-1"},"focused_pane":3}"#;

fn tab_json(tool: &str) -> String {
    format!(
        r#"{{"id":9,"root":{{"kind":"leaf","pane_id":4,"session_id":null}},"focused_pane":4,"tool":{tool}}}"#
    )
}

#[test]
fn kinds_round_trip_through_slug_and_serde() {
    for kind in ToolKind::ALL {
        assert_eq!(ToolKind::parse(kind.slug()), Some(kind));
        let json = serde_json::to_string(&kind).expect("serialize");
        assert_eq!(json, format!("\"{}\"", kind.slug()));
        let back: ToolKind = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, kind);
    }
}

#[test]
fn parse_accepts_aliases_and_rejects_unknown_names() {
    assert_eq!(ToolKind::parse("DevTools"), Some(ToolKind::DevTools));
    assert_eq!(ToolKind::parse("dev-tools"), Some(ToolKind::DevTools));
    assert_eq!(ToolKind::parse(" issues "), Some(ToolKind::Jira));
    assert_eq!(ToolKind::parse("Git"), Some(ToolKind::Git));
    assert_eq!(ToolKind::parse("browser"), None);
    assert_eq!(ToolKind::parse(""), None);
}

#[test]
fn matches_needs_every_term_in_label_or_keywords() {
    let terms = |q: &str| q.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert!(ToolKind::Git.matches(&terms("git")));
    assert!(ToolKind::DevTools.matches(&terms("kube")));
    assert!(ToolKind::Jira.matches(&terms("issues")));
    assert!(ToolKind::Inbox.matches(&terms("notif")));
    assert!(!ToolKind::Git.matches(&terms("git jira")));
    assert!(ToolKind::History.matches(&[]));
}

#[test]
fn old_tab_without_tool_field_loads_as_terminal_tab() {
    let tab: WorkspaceTab = serde_json::from_str(OLD_TAB).expect("old tab");
    assert_eq!(tab.tool, None);
    assert_eq!(tab.title.as_deref(), Some("Build"));
}

#[test]
fn terminal_tab_does_not_write_tool_field() {
    let tab: WorkspaceTab = serde_json::from_str(OLD_TAB).expect("old tab");
    let json = serde_json::to_string(&tab).expect("serialize");
    assert!(!json.contains("tool"), "{json}");
}

#[test]
fn tool_tab_round_trips_and_unknown_or_null_tool_degrades_to_terminal() {
    let tab: WorkspaceTab = serde_json::from_str(&tab_json("\"git\"")).expect("git");
    assert_eq!(tab.tool, Some(ToolKind::Git));
    let again: WorkspaceTab =
        serde_json::from_str(&serde_json::to_string(&tab).expect("ser")).expect("de");
    assert_eq!(again, tab);
    for raw in ["\"browser\"", "null", "42", "{\"kind\":\"git\"}"] {
        let tab: WorkspaceTab = serde_json::from_str(&tab_json(raw)).expect(raw);
        assert_eq!(tab.tool, None, "{raw}");
    }
}

#[test]
fn whole_old_layout_still_loads_and_keeps_tools_after_round_trip() {
    let mut layout = WorkspaceLayout::default();
    let json = serde_json::to_string(&layout).expect("ser");
    assert!(!json.contains("\"tool\""));
    let old: WorkspaceLayout = serde_json::from_str(&json).expect("old layout");
    assert_eq!(old.active_tool(), None);
    layout.pin_tool(ToolKind::Jira);
    let json = serde_json::to_string(&layout).expect("ser");
    let back: WorkspaceLayout = serde_json::from_str(&json).expect("de");
    assert_eq!(back.active_tool(), Some(ToolKind::Jira));
}

#[test]
fn shared_layout_carries_the_tool_both_ways() {
    let mut layout = WorkspaceLayout::default();
    layout.pin_tool(ToolKind::DevTools);
    let shared = SharedLayout::from_layout(&layout);
    let tools: Vec<_> = shared.spaces[0].tabs.iter().map(|t| t.tool).collect();
    assert_eq!(tools, vec![None, Some(ToolKind::DevTools)]);
    let old: SharedTab =
        serde_json::from_str(r#"{"id":1,"root":{"kind":"leaf","pane_id":1,"session_id":null}}"#)
            .expect("old shared tab");
    assert_eq!(old.tool, None);
}

#[test]
fn pin_adds_a_tool_tab_once_and_reuses_it() {
    let mut layout = WorkspaceLayout::default();
    assert_eq!(layout.tool_tab_index(ToolKind::Git), None);
    let index = layout.pin_tool(ToolKind::Git);
    assert_eq!(index, 1);
    assert_eq!(layout.tabs().len(), 2);
    assert_eq!(layout.active_tool(), Some(ToolKind::Git));
    assert_eq!(layout.active_tab().active_session_id(), None);
    layout.select_tab(0);
    assert_eq!(layout.active_tool(), None);
    assert_eq!(layout.pin_tool(ToolKind::Git), 1);
    assert_eq!(layout.tabs().len(), 2);
    assert_eq!(layout.active_tool(), Some(ToolKind::Git));
    assert_eq!(layout.pin_tool(ToolKind::Inbox), 2);
    assert_eq!(layout.tool_tab_index(ToolKind::Git), Some(1));
}

#[test]
fn pin_is_per_space() {
    let mut layout = WorkspaceLayout::default();
    layout.pin_tool(ToolKind::Git);
    layout.create_space("Other".to_owned(), None, None);
    let other = layout.spaces.len() - 1;
    layout.select_space(other);
    assert_eq!(layout.tool_tab_index(ToolKind::Git), None);
    layout.pin_tool(ToolKind::Git);
    let count = layout
        .spaces
        .iter()
        .flat_map(|s| &s.tabs)
        .filter(|t| t.tool == Some(ToolKind::Git))
        .count();
    assert_eq!(count, 2);
}

#[test]
fn closing_a_tool_tab_removes_it_and_returns_its_pane() {
    let mut layout = WorkspaceLayout::default();
    let index = layout.pin_tool(ToolKind::History);
    let pane = layout.active_tab().focused_pane;
    match layout.close_tab(index) {
        ClosePaneOutcome::ClosedTab { detached, .. } => assert_eq!(detached, vec![pane]),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(layout.tool_tab_index(ToolKind::History), None);
    assert_eq!(layout.tabs().len(), 1);
}

#[test]
fn sole_tool_tab_demotes_to_terminal_instead_of_closing() {
    let mut layout = WorkspaceLayout::default();
    let index = layout.pin_tool(ToolKind::Git);
    assert!(
        !layout.demote_sole_tool_tab(index),
        "two tabs: close normally"
    );
    let _ = layout.close_tab(0);
    assert_eq!(layout.tabs().len(), 1);
    assert!(layout.demote_sole_tool_tab(0));
    assert_eq!(layout.active_tool(), None);
    assert!(!layout.demote_sole_tool_tab(0), "already a terminal tab");
    assert!(!layout.demote_sole_tool_tab(5));
}

use serde_json::json;

use super::*;
use crate::layout::SplitAxis;

fn two_pane_layout() -> (WorkspaceLayout, PaneId, PaneId) {
    let mut layout = WorkspaceLayout::default();
    let first = layout.focused_pane_id();
    layout.assign_session_to_pane(first, Some("s-a".into()));
    let second = layout.split_focused(SplitAxis::Horizontal);
    layout.assign_session_to_pane(second, Some("s-b".into()));
    (layout, first, second)
}

#[test]
fn extract_keeps_structure_and_drops_view_state() {
    let (mut layout, _, second) = two_pane_layout();
    layout.toggle_zoom_focused_pane();
    layout.inspector_open = true;
    let shared = SharedLayout::from_layout(&layout);
    let doc = shared.to_document();
    assert_eq!(doc["schema_version"], json!(SHARED_LAYOUT_SCHEMA_VERSION));
    let encoded = doc.to_string();
    for view_only in [
        "focused_pane",
        "zoomed_pane",
        "active_tab",
        "inspector_open",
    ] {
        assert!(
            !encoded.contains(view_only),
            "{view_only} leaked: {encoded}"
        );
    }
    assert_eq!(shared.spaces[0].tabs[0].root.pane_count(), 2);
    assert!(shared.session_ids().contains("s-b"));
    assert!(shared.spaces[0].tabs[0].root.contains_pane(second));
}

#[test]
fn document_round_trip_preserves_layout_and_unknown_fields() {
    let (layout, _, _) = two_pane_layout();
    let mut shared = SharedLayout::from_layout(&layout);
    shared
        .extra
        .insert("future_field".into(), json!({ "keep": true }));
    let decoded = SharedLayout::from_document(&shared.to_document()).expect("decode");
    assert_eq!(decoded, shared);
}

#[test]
fn apply_preserves_local_focus_zoom_and_active_tab() {
    let (mut local, first, second) = two_pane_layout();
    local.focus_pane(first);
    local.toggle_zoom_focused_pane();
    let (tab2, _) = local.new_tab(Some("second".into()));
    local.select_tab(0);

    let mut remote = local.clone();
    remote.rename_tab(tab2, Some("renamed".into()));
    remote.focus_pane(second);
    let shared = SharedLayout::from_layout(&remote);

    apply_shared(&mut local, &shared);
    assert_eq!(local.active_tab_index(), 0);
    assert_eq!(local.focused_pane_id(), first);
    assert_eq!(local.zoomed_pane_id(), Some(first));
    assert_eq!(local.tabs()[1].title.as_deref(), Some("renamed"));
}

#[test]
fn apply_falls_back_when_focused_pane_tab_or_space_disappears() {
    let (mut local, first, second) = two_pane_layout();
    local.focus_pane(second);
    local.toggle_zoom_focused_pane();
    let (space, _) = local.create_space("other", None, None);
    let other_id = space.id.clone();
    let mut remote = local.clone();
    remote.close_pane(second);
    remote.delete_space(&other_id);

    apply_shared(&mut local, &SharedLayout::from_layout(&remote));
    assert_eq!(local.spaces.len(), 1);
    assert_eq!(local.active_space, 0);
    assert_eq!(local.focused_pane_id(), first);
    assert_eq!(local.zoomed_pane_id(), None);

    let empty = SharedLayout::default();
    apply_shared(&mut local, &empty);
    assert_eq!(local.spaces.len(), 1, "normalize keeps at least one Space");
    assert_eq!(local.tabs().len(), 1);
}

#[test]
fn legacy_v3_and_v1_documents_migrate() {
    let v3 = json!({
        "tabs": [{
            "id": 4,
            "title": "build",
            "root": { "kind": "leaf", "pane_id": 9, "session_id": "s-old" },
            "focused_pane": 9
        }],
        "active_tab": 0,
        "sidebar_width": 300.0
    });
    let migrated = SharedLayout::from_document(&v3).expect("v3 migrates");
    assert_eq!(migrated.spaces.len(), 1);
    assert_eq!(migrated.spaces[0].tabs[0].title.as_deref(), Some("build"));
    assert!(migrated.session_ids().contains("s-old"));

    let v1 = json!({ "pane_mode": "split", "pane_sessions": ["s-1", "s-2"] });
    let migrated = SharedLayout::from_document(&v1).expect("v1 migrates");
    assert_eq!(migrated.spaces[0].tabs[0].root.pane_count(), 2);
    assert!(migrated.session_ids().contains("s-2"));
}

#[test]
fn tabs_without_focused_pane_are_accepted() {
    let doc = json!({
        "schema_version": 1,
        "spaces": [{
            "id": "space-1",
            "tabs": [{ "id": 1, "root": { "kind": "leaf", "pane_id": 3 } }]
        }]
    });
    let shared = SharedLayout::from_document(&doc).expect("decode");
    assert_eq!(shared.spaces[0].tabs[0].root.first_pane(), PaneId(3));
}

#[test]
fn rejects_non_object_newer_and_malformed_documents() {
    assert_eq!(
        SharedLayout::from_document(&json!([1])),
        Err(SharedLayoutError::NotAnObject)
    );
    assert_eq!(
        SharedLayout::from_document(&json!({ "schema_version": 99, "spaces": [] })),
        Err(SharedLayoutError::UnsupportedVersion(99))
    );
    assert!(matches!(
        SharedLayout::from_document(&json!({ "schema_version": "x" })),
        Err(SharedLayoutError::Invalid(_))
    ));
    assert!(matches!(
        SharedLayout::from_document(&json!({ "spaces": [{ "id": "a", "tabs": "nope" }] })),
        Err(SharedLayoutError::Invalid(_))
    ));
    let newer = SharedLayoutError::UnsupportedVersion(2).to_string();
    assert!(newer.contains("read-only"), "{newer}");
}

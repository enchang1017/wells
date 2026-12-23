use std::collections::BTreeSet;

use super::manifest::{Drafts, RestoreManifest, SurfaceSnapshot, UiSnapshot};
use crate::layout::{WorkspaceLayout, WorkspaceSpace, WorkspaceTab};

#[must_use]
pub fn missing_items(expected: &RestoreManifest, actual: &RestoreManifest) -> Vec<String> {
    let mut out = Vec::new();
    layout_missing(&expected.layout, &actual.layout, &mut out);
    sessions_missing(expected, actual, &mut out);
    drafts_missing(&expected.drafts, &actual.drafts, &mut out);
    ui_missing(&expected.ui, &actual.ui, &mut out);
    if let Some(window) = &expected.window
        && !actual.window.is_some_and(|now| now.close_to(window))
    {
        out.push("Window position and size".to_owned());
    }
    out.extend(expected.not_restorable.iter().cloned());
    out
}

fn layout_missing(expected: &WorkspaceLayout, actual: &WorkspaceLayout, out: &mut Vec<String>) {
    for space in &expected.spaces {
        match actual.spaces.iter().find(|s| s.id == space.id) {
            Some(now) => space_missing(space, now, out),
            None => out.push(format!("Space {}", space.display_name())),
        }
    }
    if active_space(expected) != active_space(actual) {
        out.push("Active Space".to_owned());
    }
    if panels(expected) != panels(actual) {
        out.push("Sidebar and panel layout".to_owned());
    }
}

fn active_space(layout: &WorkspaceLayout) -> Option<&crate::layout::SpaceId> {
    layout.spaces.get(layout.active_space).map(|s| &s.id)
}

type Panels<'a> = (
    u32,
    crate::layout::SessionFilter,
    &'a Option<String>,
    [bool; 4],
    &'a Option<String>,
    BTreeSet<&'a String>,
);

fn panels(layout: &WorkspaceLayout) -> Panels<'_> {
    (
        layout.sidebar_width.to_bits(),
        layout.filter,
        &layout.active_team_tab,
        [
            layout.inspector_open,
            layout.radar_open,
            layout.sidebar_visible,
            layout.compact_mode,
        ],
        &layout.layout_profile,
        layout.dismissed_sidebar_sessions.iter().collect(),
    )
}

fn space_missing(expected: &WorkspaceSpace, actual: &WorkspaceSpace, out: &mut Vec<String>) {
    let space = expected.display_name();
    if expected.name != actual.name
        || expected.machine != actual.machine
        || expected.default_cwd != actual.default_cwd
    {
        out.push(format!("Settings of Space {space}"));
    }
    for (index, tab) in expected.tabs.iter().enumerate() {
        let label = tab_label(tab, index);
        match actual.tabs.iter().position(|t| t.id == tab.id) {
            Some(at) => {
                if at != index {
                    out.push(format!("Position of tab {label} in Space {space}"));
                }
                tab_missing(
                    tab,
                    &actual.tabs[at],
                    &format!("{label} in Space {space}"),
                    out,
                );
            }
            None => out.push(format!("Tab {label} in Space {space}")),
        }
    }
    let active_id = |s: &WorkspaceSpace| s.tabs.get(s.active_tab).map(|t| t.id);
    if active_id(expected) != active_id(actual) {
        out.push(format!("Active tab in Space {space}"));
    }
}

fn tab_label(tab: &WorkspaceTab, index: usize) -> String {
    tab.title
        .clone()
        .or_else(|| tab.tool.map(|tool| tool.label().to_owned()))
        .unwrap_or_else(|| format!("{}", index + 1))
}

fn tab_missing(
    expected: &WorkspaceTab,
    actual: &WorkspaceTab,
    where_: &str,
    out: &mut Vec<String>,
) {
    if expected.title != actual.title
        || expected.pinned != actual.pinned
        || expected.tool != actual.tool
    {
        out.push(format!("Title, pin or tool of tab {where_}"));
    }
    if expected.root != actual.root {
        out.push(format!("Splits of tab {where_}"));
    }
    if expected.focused_pane != actual.focused_pane {
        out.push(format!("Focused pane of tab {where_}"));
    }
    if expected.zoomed_pane != actual.zoomed_pane {
        out.push(format!("Zoomed pane of tab {where_}"));
    }
}

fn sessions_missing(expected: &RestoreManifest, actual: &RestoreManifest, out: &mut Vec<String>) {
    let mut gone = BTreeSet::new();
    for (id, label) in &expected.running {
        if !actual.running.contains_key(id) {
            out.push(format!("Session {label} (no longer running)"));
            gone.insert(id.as_str());
        }
    }
    for (pane, session) in &expected.attached {
        if gone.contains(session.as_str()) {
            continue;
        }
        if actual.attached.get(pane) != Some(session) {
            let label = expected.label_for(session);
            out.push(format!("Pane {pane} not reattached to session {label}"));
        }
    }
}

fn drafts_missing(expected: &Drafts, actual: &Drafts, out: &mut Vec<String>) {
    let checks = [
        (
            expected.quick_reply != actual.quick_reply,
            "Quick Reply draft",
        ),
        (
            expected.banner_reply != actual.banner_reply,
            "Needs You reply draft",
        ),
        (
            expected.new_session != actual.new_session,
            "New Session draft",
        ),
        (
            expected.history_query != actual.history_query,
            "History search",
        ),
        (
            expected.launcher != actual.launcher,
            "Launcher and its draft",
        ),
        (
            expected.preferences != actual.preferences,
            "Unsaved appearance settings",
        ),
    ];
    out.extend(
        checks
            .into_iter()
            .filter(|(differs, _)| *differs)
            .map(|(_, label)| label.to_owned()),
    );
}

fn ui_missing(expected: &UiSnapshot, actual: &UiSnapshot, out: &mut Vec<String>) {
    if expected.surface != actual.surface {
        out.push(format!(
            "Current view ({})",
            surface_label(&expected.surface)
        ));
    }
    if expected.settings != actual.settings
        && let Some(section) = &expected.settings
    {
        out.push(format!("Settings ({section})"));
    }
    if expected.tool_popup != actual.tool_popup || expected.tool_team != actual.tool_team {
        let tool = expected.tool_popup.map_or("Tool", |t| t.label());
        out.push(format!("{tool} popup"));
    }
    for overlay in expected.overlays.difference(&actual.overlays) {
        out.push(overlay.label().to_owned());
    }
    if expected.folded_teams != actual.folded_teams {
        out.push("Folded teams".to_owned());
    }
    for pane in expected.scroll.keys() {
        if !actual.scroll.contains_key(pane) {
            out.push(format!("Scroll position of pane {pane}"));
        }
    }
}

fn surface_label(surface: &SurfaceSnapshot) -> String {
    match surface {
        SurfaceSnapshot::Terminal => "terminal".to_owned(),
        SurfaceSnapshot::Dashboard(team) => format!("dashboard of {team}"),
        SurfaceSnapshot::Workflow(team) => format!("workflow of {team}"),
        SurfaceSnapshot::Git(team) => format!("git of {team}"),
    }
}

//! Maps sandboxed extensions (F48, ADR-0035) onto layout panels: `ext:<name>.<panel>` ids,
//! dock slots, registration diffs and the state snapshots extensions may read.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use wells_core::extensions::{ExtensionView, PanelDock};
use wells_protocol::SessionInfo;

use crate::layout_profiles::{DockSlot, LayoutProfiles, PanelSpec};

pub const EXTENSION_PANEL_PREFIX: &str = "ext:";

#[must_use]
pub fn extension_panel_id(extension: &str, panel: &str) -> String {
    format!("{EXTENSION_PANEL_PREFIX}{extension}.{panel}")
}

#[must_use]
pub fn parse_extension_panel_id(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix(EXTENSION_PANEL_PREFIX)?;
    let (extension, panel) = rest.split_once('.')?;
    (!extension.is_empty() && !panel.is_empty()).then_some((extension, panel))
}

#[must_use]
pub fn dock_slot(dock: PanelDock) -> DockSlot {
    match dock {
        PanelDock::Left => DockSlot::Left,
        PanelDock::Right => DockSlot::Right,
        PanelDock::Bottom => DockSlot::Bottom,
    }
}

#[must_use]
pub fn desired_panel_specs(views: &[ExtensionView]) -> Vec<PanelSpec> {
    let mut specs = Vec::new();
    for view in views {
        let Some(manifest) = &view.manifest else {
            continue;
        };
        for panel in &manifest.panels {
            let docks: Vec<DockSlot> = panel.docks.iter().copied().map(dock_slot).collect();
            let title = format!("{} › {}", view.name, panel.title);
            specs.push(PanelSpec::new(
                &extension_panel_id(&view.name, &panel.id),
                &title,
                &docks,
            ));
        }
    }
    specs
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PanelSyncReport {
    pub registered: BTreeSet<String>,
    pub errors: Vec<String>,
}

pub fn sync_extension_panels(
    profiles: &mut LayoutProfiles,
    registered: &BTreeSet<String>,
    views: &[ExtensionView],
) -> PanelSyncReport {
    let desired = desired_panel_specs(views);
    let mut report = PanelSyncReport::default();
    for id in registered {
        let still = desired
            .iter()
            .find(|spec| &spec.id == id)
            .is_some_and(|spec| profiles.registry().get(id) == Some(spec));
        if !still {
            let _ = profiles.unregister_panel(id);
        }
    }
    for spec in desired {
        let id = spec.id.clone();
        if profiles.registry().get(&id) == Some(&spec) {
            report.registered.insert(id);
            continue;
        }
        match profiles.register_panel(spec) {
            Ok(()) => {
                report.registered.insert(id);
            }
            Err(err) => report.errors.push(err),
        }
    }
    report
}

#[must_use]
pub fn sessions_state(sessions: &[SessionInfo]) -> Value {
    Value::Array(
        sessions
            .iter()
            .map(|session| {
                json!({
                    "id": session.id,
                    "address": session.address,
                    "name": session.name,
                    "status": session.status,
                })
            })
            .collect(),
    )
}

#[must_use]
pub fn layout_state(profiles: &LayoutProfiles) -> Value {
    let active = profiles.active();
    let docks: serde_json::Map<String, Value> = DockSlot::ALL
        .iter()
        .map(|slot| {
            let dock = active.docks.get(*slot);
            (
                slot.id().to_owned(),
                json!({"visible": dock.visible, "panels": dock.panels}),
            )
        })
        .collect();
    json!({"name": active.name, "docks": docks})
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use wells_core::extensions::{ExtensionStatus, Manifest, parse_manifest};

    use super::*;

    fn view(name: &str, panels: serde_json::Value) -> ExtensionView {
        let manifest: Manifest = parse_manifest(
            json!({
                "manifest_version": 2,
                "name": name,
                "version": "1",
                "entry": {"path": "main.sh"},
                "panels": panels,
            })
            .to_string()
            .as_bytes(),
        )
        .expect("manifest");
        ExtensionView {
            name: name.to_owned(),
            dir: PathBuf::from("/x"),
            status: ExtensionStatus::Unapproved,
            detail: None,
            manifest: Some(manifest),
            hash: None,
            requested: None,
            granted: None,
            runtime: None,
        }
    }

    #[test]
    fn panel_ids_round_trip_and_reject_other_ids() {
        let id = extension_panel_id("demo", "status");
        assert_eq!(id, "ext:demo.status");
        assert_eq!(parse_extension_panel_id(&id), Some(("demo", "status")));
        assert_eq!(parse_extension_panel_id("teams"), None);
        assert_eq!(parse_extension_panel_id("ext:demo"), None);
        assert_eq!(parse_extension_panel_id("ext:.x"), None);
        assert!(
            crate::layout_profiles::validate_panel_id(&extension_panel_id(
                &"a".repeat(32),
                &"b".repeat(24)
            ))
            .is_ok()
        );
    }

    #[test]
    fn sync_registers_updates_and_removes_extension_panels() {
        let mut profiles = LayoutProfiles::load(None, None);
        let views = vec![view(
            "demo",
            json!([{"id": "status", "title": "S", "docks": ["bottom"]}]),
        )];
        let first = sync_extension_panels(&mut profiles, &BTreeSet::new(), &views);
        assert!(first.errors.is_empty());
        assert!(first.registered.contains("ext:demo.status"));
        let spec = profiles.registry().get("ext:demo.status").expect("spec");
        assert_eq!(spec.docks, vec![DockSlot::Bottom]);
        assert_eq!(spec.title, "demo › S");

        let moved = vec![view(
            "demo",
            json!([{"id": "status", "title": "S", "docks": ["left"]}]),
        )];
        let second = sync_extension_panels(&mut profiles, &first.registered, &moved);
        assert_eq!(second.registered, first.registered);
        let spec = profiles.registry().get("ext:demo.status").expect("spec");
        assert_eq!(spec.docks, vec![DockSlot::Left]);

        let third = sync_extension_panels(&mut profiles, &second.registered, &[]);
        assert!(third.registered.is_empty());
        assert!(profiles.registry().get("ext:demo.status").is_none());
        assert!(profiles.unregister_panel("teams").is_err());
    }

    #[test]
    fn layout_state_lists_dock_panels() {
        let profiles = LayoutProfiles::load(None, None);
        let state = layout_state(&profiles);
        assert_eq!(state["name"], "Default");
        assert_eq!(state["docks"]["left"]["panels"][0], "teams");
        assert_eq!(sessions_state(&[]), json!([]));
    }
}

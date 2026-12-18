use std::collections::BTreeMap;

use super::controller::{LayoutChange, LayoutProfiles};
use super::model::DockSlot;
use crate::keymap::ShortcutAction;

#[must_use]
pub const fn is_layout_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::LayoutSwitch
            | ShortcutAction::LayoutDuplicate
            | ShortcutAction::LayoutReset
            | ShortcutAction::LayoutTogglePanel
            | ShortcutAction::LayoutResize
            | ShortcutAction::LayoutDelete
    )
}

#[must_use]
pub fn needs_parameters(action: ShortcutAction, params: &BTreeMap<String, String>) -> bool {
    match action {
        ShortcutAction::LayoutTogglePanel => !params.contains_key("panel"),
        ShortcutAction::LayoutResize => {
            !(params.contains_key("dock") && params.contains_key("size"))
        }
        ShortcutAction::LayoutDelete => !params.contains_key("name"),
        _ => false,
    }
}

fn required<'a>(params: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required parameter `{key}`"))
}

fn dock_param(params: &BTreeMap<String, String>) -> Result<Option<DockSlot>, String> {
    params
        .get("dock")
        .map(|raw| {
            DockSlot::parse(raw)
                .ok_or_else(|| format!("unknown dock `{raw}` (left, right, bottom)"))
        })
        .transpose()
}

fn size_param(params: &BTreeMap<String, String>) -> Result<f32, String> {
    let raw = required(params, "size")?;
    raw.trim()
        .parse::<f32>()
        .map_err(|_| format!("size `{raw}` is not a number"))
}

pub fn run_layout_action(
    profiles: &mut LayoutProfiles,
    action: ShortcutAction,
    params: &BTreeMap<String, String>,
) -> Option<Result<LayoutChange, String>> {
    let name = params.get("name").map(String::as_str);
    let result = match action {
        ShortcutAction::LayoutSwitch => profiles.switch(name),
        ShortcutAction::LayoutDuplicate => profiles.duplicate(name),
        ShortcutAction::LayoutReset => profiles.reset(),
        ShortcutAction::LayoutDelete => {
            required(params, "name").and_then(|name| profiles.delete(name))
        }
        ShortcutAction::LayoutTogglePanel => required(params, "panel").and_then(|panel| {
            dock_param(params).and_then(|dock| profiles.toggle_panel(panel, dock))
        }),
        ShortcutAction::LayoutResize => dock_param(params).and_then(|dock| {
            let dock = dock.ok_or_else(|| "missing required parameter `dock`".to_owned())?;
            size_param(params).and_then(|size| profiles.resize(dock, size))
        }),
        _ => return None,
    };
    Some(result)
}

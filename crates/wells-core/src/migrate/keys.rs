use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::json_target::{self, JsonFile};
use super::paths::{MigrateEnv, read_optional};
use super::plan::{Change, Group, ItemStatus, JsonTarget, PlanItem};

const KEYS_FILE: &str = "keys.json";
const IMPORTED_SECTIONS: &[&str] = &["global", "terminal"];

const COMMAND_MAP: &[(&str, &str)] = &[
    ("tab.new", "tab.new"),
    ("space.new", "space.new"),
    ("pane.split:right", "pane.split_right"),
    ("pane.split:down", "pane.split_down"),
    ("pane.zoom", "pane.toggle_zoom"),
    ("pane.close", "pane.close"),
    ("pane.go:left", "pane.focus_left"),
    ("pane.go:right", "pane.focus_right"),
    ("pane.go:up", "pane.focus_up"),
    ("pane.go:down", "pane.focus_down"),
    ("tab.close", "tab.close"),
    ("tab.rename", "tab.rename"),
    ("tab.next", "tab.next"),
    ("tab.prev", "tab.previous"),
    ("agent.next", "agent.next"),
    ("agent.prev", "agent.previous"),
    ("terminal.search", "terminal.find"),
    ("app.settings", "app.settings"),
    ("app.palette", "palette.actions"),
    ("app.zoom_in", "terminal.zoom_in"),
    ("app.zoom_out", "terminal.zoom_out"),
    ("app.zoom_reset", "terminal.reset_font_size"),
    ("app.hide", "app.hide"),
    ("app.hide_others", "app.hide_others"),
];

const NAMED_KEYS: &[&str] = &[
    "enter",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "left",
    "right",
    "up",
    "down",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

#[must_use]
pub fn mapped_wells_actions() -> Vec<String> {
    COMMAND_MAP
        .iter()
        .map(|(_, wells)| (*wells).to_owned())
        .chain((1..=9).map(|n| format!("tab.select_{n}")))
        .collect()
}

fn wells_action(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if let Some(index) = trimmed.strip_prefix("tab.select:")
        && let Ok(n @ 1..=9) = index.trim().parse::<u8>()
    {
        return Some(format!("tab.select_{n}"));
    }
    COMMAND_MAP
        .iter()
        .find(|(herdr, _)| *herdr == trimmed)
        .map(|(_, wells)| (*wells).to_owned())
}

pub fn herdr_chord_to_wells(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.contains(' ') {
        return Err("key sequences are not supported by Wells".to_owned());
    }
    let (mods_part, key) = if let Some(prefix) = trimmed.strip_suffix("--") {
        (prefix, "-".to_owned())
    } else {
        match trimmed.rsplit_once('-') {
            Some((mods, key)) => (mods, key.to_owned()),
            None => ("", trimmed.to_owned()),
        }
    };
    let mut flags = [false; 4];
    for token in mods_part.split('-').filter(|token| !token.is_empty()) {
        let slot = match token.to_ascii_lowercase().as_str() {
            "cmd" | "super" | "platform" | "secondary" | "command" => 0,
            "ctrl" | "control" => 1,
            "alt" | "option" | "opt" => 2,
            "shift" => 3,
            other => return Err(format!("modifier `{other}` is not supported by Wells")),
        };
        flags[slot] = true;
    }
    let key = wells_key(&key)?;
    let names = ["cmd", "ctrl", "alt", "shift"];
    let mut parts: Vec<String> = names
        .iter()
        .zip(flags)
        .filter(|(_, on)| *on)
        .map(|(name, _)| (*name).to_owned())
        .collect();
    parts.push(key);
    Ok(parts.join("+"))
}

fn wells_key(raw: &str) -> Result<String, String> {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "" => Err("empty key".to_owned()),
        "+" | "plus" => Ok("plus".to_owned()),
        "-" | "minus" => Ok("minus".to_owned()),
        "return" => Ok("enter".to_owned()),
        "esc" => Ok("escape".to_owned()),
        named if NAMED_KEYS.contains(&named) => Ok(named.to_owned()),
        single if single.chars().count() == 1 && single.chars().all(|c| c.is_ascii_graphic()) => {
            Ok(single.to_owned())
        }
        other => Err(format!("Wells cannot bind the `{other}` key")),
    }
}

pub(super) fn plan(env: &MigrateEnv) -> Vec<PlanItem> {
    let path = env.herdr.app_dir.join(KEYS_FILE);
    let source = path.display().to_string();
    let raw = match read_optional(&path) {
        Ok(None) => return Vec::new(),
        Ok(Some(raw)) => raw,
        Err(err) => return vec![item(&source, KEYS_FILE).status(ItemStatus::Unsupported, err)],
    };
    let Ok(Value::Object(sections)) = serde_json::from_str::<Value>(&raw) else {
        return vec![item(&source, KEYS_FILE).status(
            ItemStatus::Unsupported,
            "keys.json is not a JSON object; no shortcut is imported",
        )];
    };
    let keymap = json_target::load(&env.wells.keymap_path);
    let target = env.wells.keymap_path.display().to_string();
    plan_keys(&sections, &keymap, &source, &target)
}

pub(super) fn plan_keys(
    sections: &Map<String, Value>,
    keymap: &JsonFile,
    source: &str,
    target: &str,
) -> Vec<PlanItem> {
    let mut claimed: BTreeMap<String, String> = BTreeMap::new();
    let mut items = Vec::new();
    let ordered = IMPORTED_SECTIONS
        .iter()
        .filter_map(|name| sections.get_key_value(*name))
        .chain(
            sections
                .iter()
                .filter(|(name, _)| !IMPORTED_SECTIONS.contains(&name.as_str())),
        );
    for (section, bindings) in ordered {
        let Value::Object(bindings) = bindings else {
            items.push(
                item(source, &format!("keys.json:{section}"))
                    .status(ItemStatus::Unsupported, "section is not an object"),
            );
            continue;
        };
        for (chord, action) in bindings {
            let key = format!("keys.json:{section}:{chord}");
            let base = item(source, &key);
            if !IMPORTED_SECTIONS.contains(&section.as_str()) {
                items.push(base.status(ItemStatus::Unsupported, section_reason(section)));
                continue;
            }
            items.push(map_binding(
                base,
                chord,
                action,
                keymap,
                target,
                &mut claimed,
            ));
        }
    }
    items
}

fn section_reason(section: &str) -> String {
    if section.starts_with("mod:") {
        "Herdr mod shortcuts have no Wells equivalent".to_owned()
    } else if section.starts_with("layout:") {
        "layout-specific shortcuts have no Wells equivalent".to_owned()
    } else {
        format!("unknown keys.json section `{section}`")
    }
}

fn map_binding(
    base: PlanItem,
    chord: &str,
    action: &Value,
    keymap: &JsonFile,
    target: &str,
    claimed: &mut BTreeMap<String, String>,
) -> PlanItem {
    let Value::String(command) = action else {
        return base.status(
            ItemStatus::Unsupported,
            "commands with named arguments have no Wells equivalent",
        );
    };
    let Some(wells_id) = wells_action(command) else {
        return base.status(ItemStatus::Unsupported, command_reason(command));
    };
    let wells_chord = match herdr_chord_to_wells(chord) {
        Ok(chord) => chord,
        Err(reason) => return base.status(ItemStatus::Unsupported, reason),
    };
    if let Some(first) = claimed.get(&wells_id) {
        return base.status(
            ItemStatus::Unsupported,
            format!("Wells keeps one shortcut per action; `{first}` is used for `{wells_id}`"),
        );
    }
    claimed.insert(wells_id.clone(), chord.to_owned());
    classify(
        base.target(target),
        keymap,
        &wells_id,
        &wells_chord,
        command,
    )
}

fn command_reason(command: &str) -> String {
    if command.starts_with("send:") {
        "typing text from a shortcut is not supported by Wells".to_owned()
    } else if command == "terminal" {
        "Wells already passes unbound keys to the terminal".to_owned()
    } else {
        format!("`{command}` has no Wells action")
    }
}

fn classify(
    item: PlanItem,
    keymap: &JsonFile,
    action: &str,
    chord: &str,
    command: &str,
) -> PlanItem {
    let current = match keymap {
        JsonFile::Unreadable(err) => {
            return item.status(
                ItemStatus::Conflict,
                format!("{err}; fix or remove it first (it is never overwritten)"),
            );
        }
        JsonFile::Missing => None,
        JsonFile::Present(root) => {
            json_target::current_value(root, JsonTarget::Keymap, action).cloned()
        }
    };
    let item = match current {
        None => item.status(
            ItemStatus::Import,
            format!("`{command}` → Wells `{action}` on {chord}"),
        ),
        Some(Value::String(existing)) if same_chord(&existing, chord) => item.status(
            ItemStatus::AlreadyPresent,
            format!("Wells `{action}` is already on {chord}"),
        ),
        Some(existing) => item
            .status(
                ItemStatus::Conflict,
                format!("Wells `{action}` is customised to {existing} (--overwrite uses {chord})"),
            )
            .overwritable(),
    };
    item.change(Change::Json {
        target: JsonTarget::Keymap,
        key: action.to_owned(),
        value: Value::String(chord.to_owned()),
    })
}

fn same_chord(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().to_ascii_lowercase().replace(' ', "");
    norm(a) == norm(b)
}

fn item(source: &str, key: &str) -> PlanItem {
    PlanItem::new(Group::Keys, key, source)
}

use serde_json::{Map, Value};

use super::json_target::{self, JsonFile};
use super::paths::{MigrateEnv, read_optional};
use super::plan::{Change, Group, ItemStatus, JsonTarget, PlanItem};

const SETTINGS_FILE: &str = "settings.json";
const MIN_FONT_PX: f64 = 10.0;
const MAX_FONT_PX: f64 = 24.0;

pub(super) fn plan(env: &MigrateEnv) -> Vec<PlanItem> {
    let path = env.herdr.app_dir.join(SETTINGS_FILE);
    let source = path.display().to_string();
    let raw = match read_optional(&path) {
        Ok(None) => return Vec::new(),
        Ok(Some(raw)) => raw,
        Err(err) => return vec![item(&source, SETTINGS_FILE).status(ItemStatus::Unsupported, err)],
    };
    let settings = match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => map,
        _ => {
            return vec![item(&source, SETTINGS_FILE).status(
                ItemStatus::Unsupported,
                "settings.json is not a JSON object; nothing from it is imported",
            )];
        }
    };
    let prefs = json_target::load(&env.wells.preferences_path);
    let target = env.wells.preferences_path.display().to_string();
    plan_settings(&settings, &prefs, &source, &target)
}

pub(super) fn plan_settings(
    settings: &Map<String, Value>,
    prefs: &JsonFile,
    source: &str,
    target: &str,
) -> Vec<PlanItem> {
    let mut items = Vec::new();
    for (key, value) in settings {
        if key == "sounds"
            && let Value::Object(sounds) = value
        {
            for (sound_key, sound_value) in sounds {
                let full = format!("sounds.{sound_key}");
                items.push(map_one(&full, sound_value, prefs, source, target));
            }
            continue;
        }
        items.push(map_one(key, value, prefs, source, target));
    }
    items
}

fn map_one(key: &str, value: &Value, prefs: &JsonFile, source: &str, target: &str) -> PlanItem {
    let base = item(source, &format!("settings.json:{key}"));
    match wells_preference(key, value) {
        Ok((wells_key, wells_value)) => {
            classify(base.target(target), prefs, &wells_key, wells_value)
        }
        Err(reason) => base.status(ItemStatus::Unsupported, reason),
    }
}

fn wells_preference(key: &str, value: &Value) -> Result<(String, Value), String> {
    match (key, value) {
        ("font", Value::String(font)) if !font.trim().is_empty() => Ok((
            "font_family".to_owned(),
            Value::String(font.trim().to_owned()),
        )),
        ("font_size", Value::Number(number)) => {
            let size = number.as_f64().unwrap_or(0.0);
            if (MIN_FONT_PX..=MAX_FONT_PX).contains(&size) {
                Ok(("font_size_px".to_owned(), value.clone()))
            } else {
                Err(format!(
                    "Wells terminal fonts are {MIN_FONT_PX}–{MAX_FONT_PX} px; set the size in Settings › Appearance"
                ))
            }
        }
        ("sounds.enabled", Value::Bool(enabled)) => {
            Ok(("sound_enabled".to_owned(), Value::Bool(*enabled)))
        }
        (other, _) => Err(unsupported_reason(other).to_owned()),
    }
}

fn unsupported_reason(key: &str) -> &'static str {
    match key {
        "font" | "font_size" | "sounds.enabled" => "unexpected value type",
        "sounds.done" | "sounds.blocked" => {
            "Wells plays built-in chimes; pick one in Settings › Notifications"
        }
        "zoom" => "Wells has no whole-app zoom; use ⌘+ / ⌘- for the terminal font",
        "theme" | "colors" | "appearance" => {
            "Wells themes differ; choose one in Settings › Appearance"
        }
        "terminal_line_height" | "terminal_cell_width" | "terminal_scroll_speed" => {
            "Wells uses a different scale; adjust it in Settings › Appearance"
        }
        "updates" => "Wells updates are set with `wells update policy` (manual by default)",
        "worktrees" => "Wells has no worktree directory setting",
        "layouts" => "Herdr layout options have no Wells equivalent; see Wells layouts (F47)",
        _ => "Herdr app setting with no Wells equivalent",
    }
}

fn classify(item: PlanItem, prefs: &JsonFile, key: &str, value: Value) -> PlanItem {
    let current = match prefs {
        JsonFile::Unreadable(err) => {
            return item.status(
                ItemStatus::Conflict,
                format!("{err}; fix or remove it first (it is never overwritten)"),
            );
        }
        JsonFile::Missing => None,
        JsonFile::Present(root) => {
            json_target::current_value(root, JsonTarget::Preferences, key).cloned()
        }
    };
    let item = match current {
        None => item.status(ItemStatus::Import, format!("sets `{key}` to {value}")),
        Some(current) if same_value(&current, &value) => item.status(
            ItemStatus::AlreadyPresent,
            format!("`{key}` is already {value}"),
        ),
        Some(current) => item
            .status(
                ItemStatus::Conflict,
                format!(
                    "Wells has `{key}` = {current}, Herdr has {value} (--overwrite uses Herdr's)"
                ),
            )
            .overwritable(),
    };
    item.change(Change::Json {
        target: JsonTarget::Preferences,
        key: key.to_owned(),
        value,
    })
}

pub(super) fn same_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => a == b,
    }
}

fn item(source: &str, key: &str) -> PlanItem {
    PlanItem::new(Group::Settings, key, source)
}

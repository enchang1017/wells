use std::path::Path;

use serde_json::{Map, Value, json};

use super::paths::read_optional;
use super::plan::JsonTarget;

pub(super) enum JsonFile {
    Missing,
    Unreadable(String),
    Present(Map<String, Value>),
}

impl JsonTarget {
    #[must_use]
    pub const fn section(self) -> &'static str {
        match self {
            Self::Preferences => "preferences",
            Self::Keymap => "bindings",
        }
    }

    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Preferences => "preferences.json",
            Self::Keymap => "keymap.json",
        }
    }
}

pub(super) fn load(path: &Path) -> JsonFile {
    match read_optional(path) {
        Ok(None) => JsonFile::Missing,
        Ok(Some(raw)) if raw.trim().is_empty() => JsonFile::Missing,
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(map)) => JsonFile::Present(map),
            Ok(_) => JsonFile::Unreadable(format!("{} is not a JSON object", path.display())),
            Err(err) => {
                JsonFile::Unreadable(format!("{} is not valid JSON: {err}", path.display()))
            }
        },
        Err(err) => JsonFile::Unreadable(err),
    }
}

pub(super) fn current_value<'a>(
    root: &'a Map<String, Value>,
    target: JsonTarget,
    key: &str,
) -> Option<&'a Value> {
    match root.get(target.section()) {
        Some(Value::Object(section)) => section.get(key),
        _ => root.get(key),
    }
}

pub(super) fn merge(
    existing: Option<Map<String, Value>>,
    target: JsonTarget,
    edits: &[(String, Value)],
) -> Map<String, Value> {
    let mut root = existing.unwrap_or_default();
    let nested = matches!(root.get(target.section()), Some(Value::Object(_)));
    let flat = !nested && root.keys().any(|key| key != "version");
    if flat {
        for (key, value) in edits {
            root.insert(key.clone(), value.clone());
        }
        return root;
    }
    root.entry("version".to_owned()).or_insert_with(|| json!(1));
    let section = root
        .entry(target.section().to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(section) = section {
        for (key, value) in edits {
            section.insert(key.clone(), value.clone());
        }
    }
    root
}

pub(super) fn render(root: &Map<String, Value>) -> String {
    let mut text = serde_json::to_string_pretty(&Value::Object(root.clone()))
        .unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

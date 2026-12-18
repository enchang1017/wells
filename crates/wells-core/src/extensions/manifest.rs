use std::collections::BTreeSet;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::permissions::Permissions;

pub const MANIFEST_FILE: &str = "manifest.json";
pub const CURRENT_MANIFEST_VERSION: u32 = 2;
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

const MAX_NAME_CHARS: usize = 32;
const MAX_PANEL_ID_CHARS: usize = 24;
const MAX_ACTION_ID_CHARS: usize = 32;
const MAX_TITLE_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 200;
const MAX_PANELS: usize = 8;
const MAX_ACTIONS: usize = 32;
const MAX_ARGS: usize = 16;
const MAX_ARG_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelDock {
    Left,
    Right,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPoint {
    pub path: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelDecl {
    pub id: String,
    pub title: String,
    #[serde(default = "default_docks")]
    pub docks: Vec<PanelDock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionDecl {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub source_version: u32,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub entry: EntryPoint,
    pub panels: Vec<PanelDecl>,
    pub actions: Vec<ActionDecl>,
    pub permissions: Permissions,
}

impl Manifest {
    #[must_use]
    pub fn panel(&self, id: &str) -> Option<&PanelDecl> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    #[must_use]
    pub fn panel_actions(&self, panel: &PanelDecl) -> Vec<&ActionDecl> {
        match &panel.actions {
            Some(ids) => self
                .actions
                .iter()
                .filter(|action| ids.contains(&action.id))
                .collect(),
            None => self.actions.iter().collect(),
        }
    }

    #[must_use]
    pub fn has_action(&self, id: &str) -> bool {
        self.actions.iter().any(|action| action.id == id)
    }
}

fn default_docks() -> Vec<PanelDock> {
    vec![PanelDock::Right, PanelDock::Left]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyPanel {
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestV1 {
    #[serde(rename = "manifest_version")]
    _manifest_version: u32,
    name: String,
    version: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    panel: LegacyPanel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestV2 {
    #[serde(rename = "manifest_version")]
    _manifest_version: u32,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    entry: EntryPoint,
    #[serde(default)]
    panels: Vec<PanelDecl>,
    #[serde(default)]
    actions: Vec<ActionDecl>,
    #[serde(default)]
    permissions: Permissions,
}

impl From<ManifestV1> for Manifest {
    fn from(v1: ManifestV1) -> Self {
        Self {
            source_version: 1,
            name: v1.name,
            version: v1.version,
            description: None,
            entry: EntryPoint {
                path: v1.command,
                args: v1.args,
            },
            panels: vec![PanelDecl {
                id: "main".to_owned(),
                title: v1.panel.title,
                docks: default_docks(),
                actions: None,
            }],
            actions: Vec::new(),
            permissions: Permissions::none(),
        }
    }
}

impl From<ManifestV2> for Manifest {
    fn from(v2: ManifestV2) -> Self {
        Self {
            source_version: 2,
            name: v2.name,
            version: v2.version,
            description: v2.description,
            entry: v2.entry,
            panels: v2.panels,
            actions: v2.actions,
            permissions: v2.permissions,
        }
    }
}

pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "manifest is larger than {} KiB",
            MAX_MANIFEST_BYTES / 1024
        ));
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|err| format!("invalid JSON: {err}"))?;
    let version = value
        .get("manifest_version")
        .and_then(Value::as_u64)
        .ok_or("`manifest_version` must be a positive integer")?;
    let manifest: Manifest = match version {
        1 => decode::<ManifestV1>(value)?.into(),
        2 => decode::<ManifestV2>(value)?.into(),
        0 => return Err("`manifest_version` must be 1 or 2".to_owned()),
        newer => {
            return Err(format!(
                "manifest_version {newer} was written for a newer Wells (this build supports up to {CURRENT_MANIFEST_VERSION}); update Wells"
            ));
        }
    };
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|err| format!("invalid manifest: {err}"))
}

pub fn validate_manifest(manifest: &Manifest) -> Result<(), String> {
    validate_name(&manifest.name)?;
    validate_text("version", &manifest.version, MAX_NAME_CHARS)?;
    if let Some(description) = &manifest.description {
        validate_text("description", description, MAX_DESCRIPTION_CHARS)?;
    }
    validate_entry(&manifest.entry)?;
    validate_actions(&manifest.actions)?;
    validate_panels(&manifest.panels, &manifest.actions)?;
    manifest.permissions.validate()
}

pub fn validate_name(name: &str) -> Result<(), String> {
    validate_slug("name", name, MAX_NAME_CHARS, false)
}

fn validate_slug(field: &str, value: &str, max: usize, allow_dot: bool) -> Result<(), String> {
    let mut chars = value.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = chars.all(|c| {
        c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || c == '-'
            || c == '_'
            || (allow_dot && c == '.')
    });
    if !first_ok || !rest_ok || value.len() > max {
        let dot = if allow_dot { ", `.`" } else { "" };
        return Err(format!(
            "{field} `{value}` must be 1–{max} lowercase letters, digits, `-`, `_`{dot} and start with a letter or digit"
        ));
    }
    Ok(())
}

fn validate_text(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.chars().count() > max {
        return Err(format!("{field} must be 1–{max} characters"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(())
}

fn validate_entry(entry: &EntryPoint) -> Result<(), String> {
    let path = Path::new(&entry.path);
    let relative_normal = !entry.path.is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !relative_normal || entry.path.chars().any(char::is_control) {
        return Err(format!(
            "entry.path `{}` must be a relative path inside the extension folder (no `..`, no leading `/`)",
            entry.path
        ));
    }
    if entry.args.len() > MAX_ARGS {
        return Err(format!("entry.args may hold at most {MAX_ARGS} values"));
    }
    for arg in &entry.args {
        if arg.chars().count() > MAX_ARG_CHARS || arg.contains('\0') {
            return Err(format!(
                "entry.args values must be at most {MAX_ARG_CHARS} characters without NUL"
            ));
        }
    }
    Ok(())
}

fn validate_actions(actions: &[ActionDecl]) -> Result<(), String> {
    if actions.len() > MAX_ACTIONS {
        return Err(format!("at most {MAX_ACTIONS} actions are allowed"));
    }
    let mut seen = BTreeSet::new();
    for action in actions {
        validate_slug("action id", &action.id, MAX_ACTION_ID_CHARS, true)?;
        validate_text("action title", &action.title, MAX_TITLE_CHARS)?;
        if !seen.insert(action.id.as_str()) {
            return Err(format!("action `{}` is declared twice", action.id));
        }
    }
    Ok(())
}

fn validate_panels(panels: &[PanelDecl], actions: &[ActionDecl]) -> Result<(), String> {
    if panels.len() > MAX_PANELS {
        return Err(format!("at most {MAX_PANELS} panels are allowed"));
    }
    let mut seen = BTreeSet::new();
    for panel in panels {
        validate_slug("panel id", &panel.id, MAX_PANEL_ID_CHARS, false)?;
        validate_text("panel title", &panel.title, MAX_TITLE_CHARS)?;
        if !seen.insert(panel.id.as_str()) {
            return Err(format!("panel `{}` is declared twice", panel.id));
        }
        let docks: BTreeSet<_> = panel.docks.iter().collect();
        if panel.docks.is_empty() || docks.len() != panel.docks.len() {
            return Err(format!(
                "panel `{}` must list each allowed dock once",
                panel.id
            ));
        }
        for id in panel.actions.iter().flatten() {
            if !actions.iter().any(|action| &action.id == id) {
                return Err(format!(
                    "panel `{}` refers to undeclared action `{id}`",
                    panel.id
                ));
            }
        }
    }
    Ok(())
}

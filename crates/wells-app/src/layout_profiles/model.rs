use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::builtin;
use super::panels::{PanelRegistry, RETIRED_PANEL_IDS, validate_panel_id};

pub const LAYOUT_PROFILE_VERSION: u32 = 1;
pub const MAX_PROFILE_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DockSlot {
    Left,
    Right,
    Bottom,
}

impl DockSlot {
    pub const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Bottom];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        Self::ALL
            .into_iter()
            .find(|slot| slot.id().eq_ignore_ascii_case(raw))
    }

    #[must_use]
    pub const fn size_range(self) -> (f32, f32) {
        match self {
            Self::Left => (180.0, 480.0),
            Self::Right => (240.0, 640.0),
            Self::Bottom => (80.0, 480.0),
        }
    }

    #[must_use]
    pub fn clamp_size(self, size: f32) -> f32 {
        let (min, max) = self.size_range();
        if size.is_finite() {
            size.clamp(min, max)
        } else {
            min
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DockConfig {
    pub visible: bool,
    pub size: f32,
    pub panels: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl DockConfig {
    #[must_use]
    pub fn new(visible: bool, size: f32, panels: &[&str]) -> Self {
        Self {
            visible,
            size,
            panels: panels.iter().map(|p| (*p).to_owned()).collect(),
            extra: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn has_panel(&self, id: &str) -> bool {
        self.panels.iter().any(|panel| panel == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Docks {
    pub left: DockConfig,
    pub right: DockConfig,
    pub bottom: DockConfig,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Docks {
    #[must_use]
    pub fn get(&self, slot: DockSlot) -> &DockConfig {
        match slot {
            DockSlot::Left => &self.left,
            DockSlot::Right => &self.right,
            DockSlot::Bottom => &self.bottom,
        }
    }

    pub fn get_mut(&mut self, slot: DockSlot) -> &mut DockConfig {
        match slot {
            DockSlot::Left => &mut self.left,
            DockSlot::Right => &mut self.right,
            DockSlot::Bottom => &mut self.bottom,
        }
    }

    #[must_use]
    pub fn dock_of(&self, panel: &str) -> Option<DockSlot> {
        DockSlot::ALL
            .into_iter()
            .find(|slot| self.get(*slot).has_panel(panel))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutProfile {
    pub version: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    pub docks: Docks,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl LayoutProfile {
    pub fn to_json_pretty(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|json| format!("{json}\n"))
            .map_err(|err| format!("could not serialize layout “{}”: {err}", self.name))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedProfile {
    pub profile: LayoutProfile,
    pub notes: Vec<String>,
}

#[derive(Deserialize)]
struct RawProfile {
    version: Option<u32>,
    name: Option<String>,
    based_on: Option<String>,
    docks: Option<RawDocks>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawDocks {
    left: Option<RawDock>,
    right: Option<RawDock>,
    bottom: Option<RawDock>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawDock {
    visible: Option<bool>,
    size: Option<f64>,
    panels: Option<Vec<String>>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

pub fn validate_profile_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("layout name must not be empty".to_owned());
    }
    if name.chars().count() > MAX_PROFILE_NAME_CHARS {
        return Err(format!(
            "layout name must be at most {MAX_PROFILE_NAME_CHARS} characters"
        ));
    }
    if name.chars().any(char::is_control) {
        return Err("layout name must not contain control characters".to_owned());
    }
    Ok(name.to_owned())
}

pub fn parse_profile(raw: &str, registry: &PanelRegistry) -> Result<ParsedProfile, String> {
    let parsed: RawProfile =
        serde_json::from_str(raw).map_err(|err| format!("invalid layout JSON: {err}"))?;
    let version = parsed.version.unwrap_or(LAYOUT_PROFILE_VERSION);
    if version == 0 {
        return Err("unsupported layout version 0".to_owned());
    }
    if version > LAYOUT_PROFILE_VERSION {
        return Err(format!(
            "layout version {version} was written by a newer Wells; update Wells to use it"
        ));
    }
    let name = validate_profile_name(parsed.name.as_deref().unwrap_or_default())?;
    let based_on = parsed
        .based_on
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty());
    let fallback = builtin::origin_of(based_on.as_deref());
    let mut notes = Vec::new();
    let docks = parse_docks(parsed.docks, &fallback.docks, &mut notes)?;
    let profile = LayoutProfile {
        version: LAYOUT_PROFILE_VERSION,
        name,
        based_on,
        docks,
        extra: parsed.extra,
    };
    validate_panels(&profile.docks, registry, &mut notes)?;
    Ok(ParsedProfile { profile, notes })
}

fn parse_docks(
    raw: Option<RawDocks>,
    fallback: &Docks,
    notes: &mut Vec<String>,
) -> Result<Docks, String> {
    let Some(raw) = raw else {
        return Ok(fallback.clone());
    };
    Ok(Docks {
        left: parse_dock(raw.left, DockSlot::Left, fallback, notes)?,
        right: parse_dock(raw.right, DockSlot::Right, fallback, notes)?,
        bottom: parse_dock(raw.bottom, DockSlot::Bottom, fallback, notes)?,
        extra: raw.extra,
    })
}

fn parse_dock(
    raw: Option<RawDock>,
    slot: DockSlot,
    fallback: &Docks,
    notes: &mut Vec<String>,
) -> Result<DockConfig, String> {
    let base = fallback.get(slot);
    let Some(raw) = raw else {
        return Ok(base.clone());
    };
    let size = match raw.size {
        None => base.size,
        Some(size) => {
            let requested = size as f32;
            let clamped = slot.clamp_size(requested);
            if clamped != requested {
                notes.push(format!(
                    "docks.{}.size {size} is outside {:?}; using {clamped}",
                    slot.id(),
                    slot.size_range()
                ));
            }
            clamped
        }
    };
    let panels = match raw.panels {
        None => base.panels.clone(),
        Some(panels) => panels.into_iter().map(|p| p.trim().to_owned()).collect(),
    };
    Ok(DockConfig {
        visible: raw.visible.unwrap_or(base.visible),
        size,
        panels,
        extra: raw.extra,
    })
}

fn validate_panels(
    docks: &Docks,
    registry: &PanelRegistry,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let mut seen = HashSet::new();
    for slot in DockSlot::ALL {
        for panel in &docks.get(slot).panels {
            validate_panel_id(panel).map_err(|err| format!("docks.{}: {err}", slot.id()))?;
            if !seen.insert(panel.as_str()) {
                return Err(format!("panel `{panel}` appears more than once"));
            }
            match registry.get(panel) {
                Some(spec) if !spec.allows(slot) => {
                    let allowed: Vec<&str> = spec.docks.iter().map(|d| d.id()).collect();
                    return Err(format!(
                        "panel `{panel}` cannot be placed in the {} dock (allowed: {})",
                        slot.id(),
                        allowed.join(", ")
                    ));
                }
                Some(_) => {}
                None if RETIRED_PANEL_IDS.contains(&panel.as_str()) => {}
                None => notes.push(format!(
                    "unknown panel `{panel}` in the {} dock is kept but not shown",
                    slot.id()
                )),
            }
        }
    }
    Ok(())
}

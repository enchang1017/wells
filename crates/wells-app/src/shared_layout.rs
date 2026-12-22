//! Shared part of the workspace layout (Spaces, tabs, split trees) exchanged through the
//! daemon, separated from per-client view state such as focus and zoom (ADR-0030).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::layout::{PaneId, SpaceId, SplitNode, WorkspaceLayout, WorkspaceSpace, WorkspaceTab};

/// Schema version written into every shared layout document.
pub const SHARED_LAYOUT_SCHEMA_VERSION: u64 = 1;

const SCHEMA_VERSION_KEY: &str = "schema_version";

/// One shared tab: identity, title, pin state, and split tree with session bindings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedTab {
    /// Stable tab id.
    pub id: u64,
    /// Optional explicit title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether the tab is pinned.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Split tree with pane ids and mounted session ids.
    pub root: SplitNode,
    /// Tool pinned into this tab (ADR-0050); `None` for a terminal tab.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::tool_tab::deserialize_tool"
    )]
    pub tool: Option<crate::tool_tab::ToolKind>,
}

/// One shared Space: identity, name, machine, folder, and ordered tabs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedSpace {
    /// Stable Space id.
    pub id: SpaceId,
    /// Custom name (empty = automatic).
    #[serde(default)]
    pub name: String,
    /// Remote machine alias (`None` = local).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Default working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cwd: Option<String>,
    /// Ordered tabs.
    pub tabs: Vec<SharedTab>,
}

/// Shared layout document body.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SharedLayout {
    /// Ordered Spaces.
    pub spaces: Vec<SharedSpace>,
    /// Unknown top-level document fields preserved for newer clients.
    pub extra: BTreeMap<String, Value>,
}

/// Why a daemon document could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedLayoutError {
    /// The document is not a JSON object.
    NotAnObject,
    /// The document was written by a newer client.
    UnsupportedVersion(u64),
    /// The document could not be decoded.
    Invalid(String),
}

impl fmt::Display for SharedLayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnObject => write!(f, "shared layout document is not a JSON object"),
            Self::UnsupportedVersion(v) => write!(
                f,
                "shared layout schema {v} is newer than supported {SHARED_LAYOUT_SCHEMA_VERSION}; \
                 layout sync is read-only until this app is updated"
            ),
            Self::Invalid(detail) => write!(f, "shared layout document is invalid: {detail}"),
        }
    }
}

impl std::error::Error for SharedLayoutError {}

impl SharedTab {
    /// Session ids mounted anywhere in this tab.
    pub fn session_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_sessions(&self.root, &mut out);
        out
    }
}

impl SharedSpace {
    /// Session ids mounted anywhere in this Space.
    pub fn session_ids(&self) -> Vec<String> {
        self.tabs.iter().flat_map(SharedTab::session_ids).collect()
    }
}

impl SharedLayout {
    /// Extracts the shared structure from a full local layout.
    pub fn from_layout(layout: &WorkspaceLayout) -> Self {
        let spaces = layout
            .spaces
            .iter()
            .map(|space| SharedSpace {
                id: space.id.clone(),
                name: space.name.clone(),
                machine: space.machine.clone(),
                default_cwd: space.default_cwd.clone(),
                tabs: space
                    .tabs
                    .iter()
                    .map(|tab| SharedTab {
                        id: tab.id,
                        title: tab.title.clone(),
                        pinned: tab.pinned,
                        root: tab.root.clone(),
                        tool: tab.tool,
                    })
                    .collect(),
            })
            .collect();
        Self {
            spaces,
            extra: BTreeMap::new(),
        }
    }

    /// Every session id mounted anywhere in the document.
    pub fn session_ids(&self) -> HashSet<String> {
        self.spaces
            .iter()
            .flat_map(SharedSpace::session_ids)
            .collect()
    }

    /// Encodes this layout as a versioned daemon document.
    pub fn to_document(&self) -> Value {
        let mut map = Map::new();
        for (key, value) in &self.extra {
            map.insert(key.clone(), value.clone());
        }
        map.insert(
            SCHEMA_VERSION_KEY.to_owned(),
            Value::from(SHARED_LAYOUT_SCHEMA_VERSION),
        );
        map.insert(
            "spaces".to_owned(),
            serde_json::to_value(&self.spaces).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
        Value::Object(map)
    }

    /// Decodes a daemon document, migrating legacy `layout.json` shapes (v1–v4).
    pub fn from_document(document: &Value) -> Result<Self, SharedLayoutError> {
        let Some(object) = document.as_object() else {
            return Err(SharedLayoutError::NotAnObject);
        };
        if let Some(version) = object.get(SCHEMA_VERSION_KEY) {
            let version = version.as_u64().ok_or_else(|| {
                SharedLayoutError::Invalid(format!("{SCHEMA_VERSION_KEY} must be an integer"))
            })?;
            if version > SHARED_LAYOUT_SCHEMA_VERSION {
                return Err(SharedLayoutError::UnsupportedVersion(version));
            }
        }
        let mut layout: WorkspaceLayout = serde_json::from_value(document.clone())
            .map_err(|err| SharedLayoutError::Invalid(err.to_string()))?;
        layout.normalize();
        let mut shared = Self::from_layout(&layout);
        shared.extra = layout
            .extra
            .into_iter()
            .filter(|(key, _)| key != SCHEMA_VERSION_KEY)
            .collect();
        Ok(shared)
    }
}

/// Replaces the shared structure of `layout` with `shared`, keeping this client's active
/// Space, active tabs, focus, and zoom wherever their ids still exist.
pub fn apply_shared(layout: &mut WorkspaceLayout, shared: &SharedLayout) {
    let view = ViewState::capture(layout);
    layout.spaces = shared
        .spaces
        .iter()
        .map(|space| view.restore_space(space))
        .collect();
    layout.active_space = view.active_space_index(&layout.spaces);
    layout.normalize();
}

struct TabView {
    focused: PaneId,
    zoomed: Option<PaneId>,
}

struct ViewState {
    active_space_id: SpaceId,
    active_space_index: usize,
    active_tab_ids: HashMap<SpaceId, (u64, usize)>,
    tabs: HashMap<u64, TabView>,
}

impl ViewState {
    fn capture(layout: &WorkspaceLayout) -> Self {
        let mut active_tab_ids = HashMap::new();
        let mut tabs = HashMap::new();
        for space in &layout.spaces {
            let index = space.active_tab.min(space.tabs.len().saturating_sub(1));
            if let Some(tab) = space.tabs.get(index) {
                active_tab_ids.insert(space.id.clone(), (tab.id, index));
            }
            for tab in &space.tabs {
                let view = TabView {
                    focused: tab.focused_pane,
                    zoomed: tab.zoomed_pane,
                };
                tabs.insert(tab.id, view);
            }
        }
        Self {
            active_space_id: layout.active_space().id.clone(),
            active_space_index: layout.active_space,
            active_tab_ids,
            tabs,
        }
    }

    fn restore_space(&self, space: &SharedSpace) -> WorkspaceSpace {
        let tabs: Vec<WorkspaceTab> = space.tabs.iter().map(|t| self.restore_tab(t)).collect();
        let active_tab = match self.active_tab_ids.get(&space.id) {
            Some((tab_id, old_index)) => tabs
                .iter()
                .position(|tab| tab.id == *tab_id)
                .unwrap_or_else(|| (*old_index).min(tabs.len().saturating_sub(1))),
            None => 0,
        };
        WorkspaceSpace {
            id: space.id.clone(),
            name: space.name.clone(),
            machine: space.machine.clone(),
            default_cwd: space.default_cwd.clone(),
            tabs,
            active_tab,
        }
    }

    fn restore_tab(&self, tab: &SharedTab) -> WorkspaceTab {
        let view = self.tabs.get(&tab.id);
        let focused_pane = view
            .map(|v| v.focused)
            .filter(|pane| tab.root.contains_pane(*pane))
            .unwrap_or_else(|| tab.root.first_pane());
        let zoomed_pane = view
            .and_then(|v| v.zoomed)
            .filter(|pane| tab.root.contains_pane(*pane));
        WorkspaceTab {
            id: tab.id,
            title: tab.title.clone(),
            pinned: tab.pinned,
            zoomed_pane,
            root: tab.root.clone(),
            focused_pane,
            tool: tab.tool,
        }
    }

    fn active_space_index(&self, spaces: &[WorkspaceSpace]) -> usize {
        spaces
            .iter()
            .position(|space| space.id == self.active_space_id)
            .unwrap_or_else(|| self.active_space_index.min(spaces.len().saturating_sub(1)))
    }
}

fn collect_sessions(node: &SplitNode, out: &mut Vec<String>) {
    match node {
        SplitNode::Leaf { session_id, .. } => {
            if let Some(id) = session_id {
                out.push(id.clone());
            }
        }
        SplitNode::Split { first, second, .. } => {
            collect_sessions(first, out);
            collect_sessions(second, out);
        }
    }
}

#[cfg(test)]
#[path = "shared_layout_tests.rs"]
mod tests;

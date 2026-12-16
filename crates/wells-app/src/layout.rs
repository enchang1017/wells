//! Serializable recursive split-tree, workspace tabs, and project spaces layout
//! (`~/.config/wells/layout.json`) for `wells-app` (ADR-0013, ADR-0017).

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Default sidebar width in logical pixels.
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 280.0;
/// Minimum allowed sidebar width in logical pixels.
pub const MIN_SIDEBAR_WIDTH: f32 = 180.0;
/// Maximum allowed sidebar width in logical pixels.
pub const MAX_SIDEBAR_WIDTH: f32 = 480.0;

/// Minimum allowed split ratio for any [`SplitNode::Split`].
pub const MIN_SPLIT_RATIO: f32 = 0.15;
/// Maximum allowed split ratio for any [`SplitNode::Split`].
pub const MAX_SPLIT_RATIO: f32 = 0.85;
/// Default balanced split ratio (`50/50`).
pub const DEFAULT_SPLIT_RATIO: f32 = 0.5;

/// Monotonically increasing identifier for a terminal pane leaf inside [`WorkspaceLayout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PaneId(pub u64);

impl fmt::Display for PaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pane-{}", self.0)
    }
}

/// Stable identifier for a [`WorkspaceSpace`] (never keyed by working directory).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SpaceId(pub String);

impl SpaceId {
    /// Creates a new [`SpaceId`].
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the underlying identifier string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SpaceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<String> for SpaceId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SpaceId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Split orientation for a [`SplitNode::Split`] branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Side-by-side left/right split (`⌘D`).
    Horizontal,
    /// Stacked top/bottom split (`⌘⇧D`).
    Vertical,
}

/// Cardinal direction for geometric split-pane focus navigation (`⌘⌥Arrows`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavDirection {
    /// Move focus to the nearest pane to the left.
    Left,
    /// Move focus to the nearest pane to the right.
    Right,
    /// Move focus to the nearest pane above.
    Up,
    /// Move focus to the nearest pane below.
    Down,
}

/// Recursive binary split tree representing the pane layout inside a [`WorkspaceTab`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SplitNode {
    /// Terminal pane leaf optionally bound to a managed `wells` session ID.
    Leaf {
        /// Unique pane identifier across the workspace.
        pane_id: PaneId,
        /// Optional session ID currently attached to this pane.
        #[serde(default)]
        session_id: Option<String>,
    },
    /// Split branch dividing available space between `first` (`ratio`) and `second` (`1 - ratio`).
    Split {
        /// Horizontal (left/right) or Vertical (top/bottom) split axis.
        axis: SplitAxis,
        /// Fractional size of `first`, clamped to `[MIN_SPLIT_RATIO, MAX_SPLIT_RATIO]`.
        ratio: f32,
        /// Left (Horizontal) or Top (Vertical) child subtree.
        first: Box<SplitNode>,
        /// Right (Horizontal) or Bottom (Vertical) child subtree.
        second: Box<SplitNode>,
    },
}

/// Result of closing a pane or workspace tab (`⌘W`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosePaneOutcome {
    /// Closed a split pane inside the active tab and promoted its sibling.
    ClosedPane {
        /// Pane IDs that must be detached from `AppBackend`.
        detached: Vec<PaneId>,
        /// Newly focused pane ID after sibling promotion.
        new_focus: PaneId,
    },
    /// Closed an entire tab because its last pane was closed (or the tab itself was closed).
    ClosedTab {
        /// Pane IDs from the closed tab that must be detached from `AppBackend`.
        detached: Vec<PaneId>,
        /// Newly focused pane ID in the surviving active tab.
        new_focus: PaneId,
    },
    /// Attempted to close the last pane of the last tab; caller should close the window.
    CloseWindow,
    /// Attempted to close a pinned tab without unpinning or explicit force close.
    PinnedTabProtected,
}

/// Result of parking (stashing) a workspace tab out of the active tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParkTabOutcome {
    /// Stashed the tab into `parked_tabs` while keeping background daemon sessions alive.
    Parked {
        /// Identifier of the parked tab.
        tab_id: u64,
        /// Pane IDs from the parked tab that must be detached from `AppBackend`.
        detached: Vec<PaneId>,
        /// Newly focused pane ID in the surviving active tab.
        new_focus: PaneId,
    },
    /// Cannot park the sole remaining tab of a Space (invariant: always `>= 1` tab per Space).
    CannotParkLastTab,
    /// No tab matched the requested tab ID.
    NotFound,
}

/// Result of moving a workspace tab from one Space to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveTabOutcome {
    /// Moved the tab to the target Space with its split tree and session bindings intact.
    Moved {
        /// Identifier of the moved tab.
        tab_id: u64,
        /// Newly created blank replacement pane in the source Space if the moved tab was
        /// its sole remaining tab (preserving the `>= 1` tab per Space invariant).
        replacement_pane: Option<PaneId>,
        /// Focused pane ID after the move (inside the moved tab in the target Space).
        new_focus: PaneId,
    },
    /// The tab already belongs to the requested target Space.
    AlreadyInSpace,
    /// Either the tab ID or the target Space ID was not found.
    NotFound,
}

/// Result of deleting a [`WorkspaceSpace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseSpaceOutcome {
    /// Removed the space and returned all its pane IDs so the caller detaches without killing
    /// underlying daemon sessions.
    ClosedSpace {
        /// Pane IDs from every tab in the deleted space that must be detached from `AppBackend`.
        detached: Vec<PaneId>,
        /// Active space index after removal.
        new_active_space: usize,
        /// Newly focused pane ID in the surviving active space.
        new_focus: PaneId,
    },
    /// Attempted to delete the last remaining space (invariant: always `>= 1` space).
    CannotDeleteLast,
    /// No space matched the requested [`SpaceId`].
    NotFound,
}

/// Native workspace tab holding an independent recursive [`SplitNode`] tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceTab {
    /// Stable tab identifier.
    pub id: u64,
    /// Optional explicit user title (falls back to focused session name or `Tab N`).
    #[serde(default)]
    pub title: Option<String>,
    /// Whether this tab is pinned to the front of the tab strip and protected from accidental close.
    #[serde(default)]
    pub pinned: bool,
    /// Temporarily zoomed split pane filling the tab viewport while preserving the split tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoomed_pane: Option<PaneId>,
    /// Root of this tab's recursive split tree.
    pub root: SplitNode,
    /// Currently focused leaf pane within this tab.
    pub focused_pane: PaneId,
}

/// A stashed workspace tab parked out of the active tab strip while keeping daemon sessions alive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParkedTab {
    /// The stashed workspace tab with its full split tree and session bindings preserved.
    pub tab: WorkspaceTab,
    /// The Space from which this tab was originally parked.
    pub source_space_id: SpaceId,
    /// UNIX epoch timestamp (ms) when this tab was parked.
    #[serde(default)]
    pub parked_at_ms: u64,
}

/// Top-level project workspace container orthogonal to Teams (ADR-0017).
///
/// Multiple Spaces may share the exact same `default_cwd` or target different machines;
/// identity is always [`SpaceId`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSpace {
    /// Stable Space identifier.
    pub id: SpaceId,
    /// Human-readable Space name.
    pub name: String,
    /// Optional remote machine alias (`None` = local).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Optional default working directory for new tabs/splits in this Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cwd: Option<String>,
    /// Ordered workspace tabs inside this Space (invariant: always `>= 1` tab).
    pub tabs: Vec<WorkspaceTab>,
    /// Index of the currently active tab in this Space (`0..tabs.len()`).
    #[serde(default)]
    pub active_tab: usize,
}

/// Sidebar session list filter tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFilter {
    /// Show all sessions (running and exited).
    #[default]
    All,
    /// Show only running sessions that need user attention (`blocked` or `error`).
    Attention,
    /// Show all running/starting sessions.
    Running,
    /// Show only exited sessions.
    Exited,
}

impl SessionFilter {
    /// Ordered list of all filter tabs for toolbar/sidebar rendering.
    pub const ALL: [Self; 4] = [Self::All, Self::Attention, Self::Running, Self::Exited];

    /// Short human-readable tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Attention => "Attention",
            Self::Running => "Running",
            Self::Exited => "Exited",
        }
    }
}

/// Persistent workspace layout stored as JSON (`~/.config/wells/layout.json`).
///
/// Supports top-level Project Spaces (`spaces`), arbitrary recursive split trees, and native
/// workspace tabs, with seamless backwards-compatible migration from legacy F13/F20 (v1/v2)
/// and F21 (v3) `layout.json` files.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkspaceLayout {
    /// Ordered project spaces (invariant: always `>= 1` space).
    pub spaces: Vec<WorkspaceSpace>,
    /// Index of the currently active space (`0..spaces.len()`).
    pub active_space: usize,
    /// Next space ID counter to allocate (`space-<n>`).
    pub next_space_id: u64,
    /// Next tab ID to allocate (globally unique across all spaces).
    pub next_tab_id: u64,
    /// Next pane ID to allocate (globally unique across all spaces).
    pub next_pane_id: u64,
    /// Attention sidebar width in logical pixels.
    pub sidebar_width: f32,
    /// Active sidebar session filter.
    pub filter: SessionFilter,
    /// Active top Team filter (`None` = `All`, `Some(team_id)` = specific team).
    #[serde(default)]
    pub active_team_tab: Option<String>,
    /// Whether the right-side dockable Agent Inspector panel is open.
    #[serde(default)]
    pub inspector_open: bool,
    /// Session IDs explicitly dismissed from the sidebar by closing their last workspace pane.
    #[serde(default)]
    pub dismissed_sidebar_sessions: HashSet<String>,
    /// Whether the team sidebar is visible.
    pub sidebar_visible: bool,
    /// Whether workspace controls use the compact presentation.
    #[serde(default)]
    pub compact_mode: bool,
    /// Stashed workspace tabs parked out of the active strip while keeping daemon sessions alive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked_tabs: Vec<ParkedTab>,
    /// Session IDs explicitly parked (shelved) out of active panes while keeping their daemon
    /// processes alive and peekable.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub parked_session_ids: HashSet<String>,
    /// Optional custom terminal monospace font size in logical pixels (`[10.0, 24.0]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_font_size: Option<f32>,
    /// Fields this version does not interpret. They round-trip through `layout.json`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Alias kept for clarity in documentation and tests referencing `LayoutConfig`.
pub type LayoutConfig = WorkspaceLayout;

impl Default for WorkspaceLayout {
    fn default() -> Self {
        let initial_pane = PaneId(1);
        Self {
            spaces: vec![WorkspaceSpace {
                id: SpaceId::new("space-1"),
                name: "Default".to_owned(),
                machine: None,
                default_cwd: None,
                tabs: vec![WorkspaceTab {
                    id: 1,
                    title: None,
                    pinned: false,
                    zoomed_pane: None,
                    root: SplitNode::Leaf {
                        pane_id: initial_pane,
                        session_id: None,
                    },
                    focused_pane: initial_pane,
                }],
                active_tab: 0,
            }],
            active_space: 0,
            next_space_id: 2,
            next_tab_id: 2,
            next_pane_id: 2,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
            active_team_tab: None,
            inspector_open: false,
            dismissed_sidebar_sessions: HashSet::new(),
            sidebar_visible: true,
            compact_mode: false,
            parked_tabs: Vec::new(),
            parked_session_ids: HashSet::new(),
            terminal_font_size: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyPaneMode {
    Single,
    Split,
    Grid,
}

#[derive(Deserialize)]
#[serde(default)]
struct RawWorkspaceLayout {
    // v4 Spaces fields:
    spaces: Option<Vec<WorkspaceSpace>>,
    active_space: usize,
    next_space_id: Option<u64>,
    // v3 top-level tab fields for seamless migration:
    tabs: Option<Vec<WorkspaceTab>>,
    active_tab: usize,
    next_tab_id: Option<u64>,
    next_pane_id: Option<u64>,
    // Legacy F13/F20 (v1/v2) fields for automatic migration:
    split: Option<bool>,
    split_enabled: Option<bool>,
    pane_mode: Option<LegacyPaneMode>,
    focused_pane: Option<usize>,
    pane_sessions: Option<Vec<Option<String>>>,
    // Common workspace fields:
    sidebar_width: f32,
    filter: SessionFilter,
    active_team_tab: Option<String>,
    inspector_open: bool,
    #[serde(default)]
    dismissed_sidebar_sessions: HashSet<String>,
    sidebar_visible: bool,
    compact_mode: bool,
    #[serde(default)]
    parked_tabs: Vec<ParkedTab>,
    #[serde(default)]
    parked_session_ids: HashSet<String>,
    #[serde(default)]
    terminal_font_size: Option<f32>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Default for RawWorkspaceLayout {
    fn default() -> Self {
        Self {
            spaces: None,
            active_space: 0,
            next_space_id: None,
            tabs: None,
            active_tab: 0,
            next_tab_id: None,
            next_pane_id: None,
            split: None,
            split_enabled: None,
            pane_mode: None,
            focused_pane: None,
            pane_sessions: None,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
            active_team_tab: None,
            inspector_open: false,
            dismissed_sidebar_sessions: HashSet::new(),
            sidebar_visible: true,
            compact_mode: false,
            parked_tabs: Vec::new(),
            parked_session_ids: HashSet::new(),
            terminal_font_size: None,
            extra: BTreeMap::new(),
        }
    }
}

impl<'de> Deserialize<'de> for WorkspaceLayout {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawWorkspaceLayout::deserialize(deserializer)?;

        let (spaces, active_space, next_space_id, next_tab_id, next_pane_id) = match raw.spaces {
            Some(spaces) if !spaces.is_empty() => (
                spaces,
                raw.active_space,
                raw.next_space_id.unwrap_or(1),
                raw.next_tab_id.unwrap_or(1),
                raw.next_pane_id.unwrap_or(1),
            ),
            _ => {
                let (tabs, active_tab, next_tab_id, next_pane_id) = match raw.tabs {
                    Some(tabs) if !tabs.is_empty() => (
                        tabs,
                        raw.active_tab,
                        raw.next_tab_id.unwrap_or(1),
                        raw.next_pane_id.unwrap_or(1),
                    ),
                    _ => migrate_legacy_layout(
                        raw.pane_mode,
                        raw.split,
                        raw.split_enabled,
                        raw.focused_pane.unwrap_or(0),
                        raw.pane_sessions.unwrap_or_default(),
                    ),
                };
                let default_space = WorkspaceSpace {
                    id: SpaceId::new("space-1"),
                    name: "Default".to_owned(),
                    machine: None,
                    default_cwd: None,
                    tabs,
                    active_tab,
                };
                (vec![default_space], 0, 2, next_tab_id, next_pane_id)
            }
        };

        let mut layout = Self {
            spaces,
            active_space,
            next_space_id,
            next_tab_id,
            next_pane_id,
            sidebar_width: raw.sidebar_width,
            filter: raw.filter,
            active_team_tab: raw.active_team_tab,
            inspector_open: raw.inspector_open,
            dismissed_sidebar_sessions: raw.dismissed_sidebar_sessions,
            sidebar_visible: raw.sidebar_visible,
            compact_mode: raw.compact_mode,
            parked_tabs: raw.parked_tabs,
            parked_session_ids: raw.parked_session_ids,
            terminal_font_size: raw.terminal_font_size,
            extra: raw.extra,
        };
        layout.normalize();
        Ok(layout)
    }
}

fn migrate_legacy_layout(
    pane_mode: Option<LegacyPaneMode>,
    split: Option<bool>,
    split_enabled: Option<bool>,
    focused_idx: usize,
    raw_sessions: Vec<Option<String>>,
) -> (Vec<WorkspaceTab>, usize, u64, u64) {
    let mut slots: [Option<String>; 4] = std::array::from_fn(|_| None);
    for (dst, src) in slots.iter_mut().zip(raw_sessions) {
        *dst = src.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    }

    let legacy_split = split.or(split_enabled).unwrap_or(false);
    let effective_mode = match pane_mode {
        Some(mode) => mode,
        None if legacy_split => LegacyPaneMode::Split,
        None => LegacyPaneMode::Single,
    };

    let (root, pane_count) = match effective_mode {
        LegacyPaneMode::Single => (
            SplitNode::Leaf {
                pane_id: PaneId(1),
                session_id: slots[0].take(),
            },
            1usize,
        ),
        LegacyPaneMode::Split => (
            SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: DEFAULT_SPLIT_RATIO,
                first: Box::new(SplitNode::Leaf {
                    pane_id: PaneId(1),
                    session_id: slots[0].take(),
                }),
                second: Box::new(SplitNode::Leaf {
                    pane_id: PaneId(2),
                    session_id: slots[1].take(),
                }),
            },
            2usize,
        ),
        LegacyPaneMode::Grid => (
            SplitNode::Split {
                axis: SplitAxis::Vertical,
                ratio: DEFAULT_SPLIT_RATIO,
                first: Box::new(SplitNode::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: DEFAULT_SPLIT_RATIO,
                    first: Box::new(SplitNode::Leaf {
                        pane_id: PaneId(1),
                        session_id: slots[0].take(),
                    }),
                    second: Box::new(SplitNode::Leaf {
                        pane_id: PaneId(2),
                        session_id: slots[1].take(),
                    }),
                }),
                second: Box::new(SplitNode::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: DEFAULT_SPLIT_RATIO,
                    first: Box::new(SplitNode::Leaf {
                        pane_id: PaneId(3),
                        session_id: slots[2].take(),
                    }),
                    second: Box::new(SplitNode::Leaf {
                        pane_id: PaneId(4),
                        session_id: slots[3].take(),
                    }),
                }),
            },
            4usize,
        ),
    };

    let focused_pane = PaneId((focused_idx.min(pane_count - 1) + 1) as u64);
    let tab = WorkspaceTab {
        id: 1,
        title: None,
        pinned: false,
        zoomed_pane: None,
        root,
        focused_pane,
    };
    (vec![tab], 0, 2, (pane_count + 1) as u64)
}

/// Layout loaded from disk, plus whether a later save may replace that file.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedLayout {
    /// Parsed layout, or the default when the file is missing or unreadable.
    pub layout: WorkspaceLayout,
    /// `false` when the file exists but could not be parsed or read.
    ///
    /// A later click must not replace that file with defaults.
    pub persist: bool,
}

#[derive(Debug, Clone, Copy)]
struct PaneRect {
    pane_id: PaneId,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl PaneRect {
    fn center_x(self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }

    fn center_y(self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
}

enum RemoveLeafResult {
    NotFound,
    RemoveSelf,
    Removed { new_focus: PaneId },
}

fn clamp_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        DEFAULT_SPLIT_RATIO
    } else {
        ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
    }
}

impl SplitNode {
    fn collect_session_ids(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf {
                session_id: Some(session_id),
                ..
            } => out.push(session_id.clone()),
            Self::Leaf { .. } => {}
            Self::Split { first, second, .. } => {
                first.collect_session_ids(out);
                second.collect_session_ids(out);
            }
        }
    }

    /// Appends all leaf [`PaneId`]s in left-to-right / top-to-bottom traversal order.
    pub fn collect_pane_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf { pane_id, .. } => out.push(*pane_id),
            Self::Split { first, second, .. } => {
                first.collect_pane_ids(out);
                second.collect_pane_ids(out);
            }
        }
    }

    /// Returns all leaf [`PaneId`]s in left-to-right / top-to-bottom order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        self.collect_pane_ids(&mut ids);
        ids
    }

    /// Returns the total number of leaf panes in this subtree.
    pub fn pane_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.pane_count() + second.pane_count(),
        }
    }

    /// Returns `true` if `pane_id` exists in this subtree.
    pub fn contains_pane(&self, target: PaneId) -> bool {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id == target,
            Self::Split { first, second, .. } => {
                first.contains_pane(target) || second.contains_pane(target)
            }
        }
    }

    /// Returns the first (leftmost / topmost) leaf [`PaneId`] in this subtree.
    pub fn first_pane(&self) -> PaneId {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { first, .. } => first.first_pane(),
        }
    }

    /// Returns the last (rightmost / bottommost) leaf [`PaneId`] in this subtree.
    pub fn last_pane(&self) -> PaneId {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { second, .. } => second.last_pane(),
        }
    }

    /// Looks up the session ID currently bound to `target`.
    pub fn session_for_pane(&self, target: PaneId) -> Option<&str> {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => (*pane_id == target)
                .then_some(session_id.as_deref())
                .flatten(),
            Self::Split { first, second, .. } => first
                .session_for_pane(target)
                .or_else(|| second.session_for_pane(target)),
        }
    }

    /// Assigns `new_session` to leaf `target`, returning `true` if found.
    pub fn set_session_for_pane(&mut self, target: PaneId, new_session: Option<String>) -> bool {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => {
                if *pane_id == target {
                    *session_id = new_session
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                    true
                } else {
                    false
                }
            }
            Self::Split { first, second, .. } => {
                first.set_session_for_pane(target, new_session.clone())
                    || second.set_session_for_pane(target, new_session)
            }
        }
    }

    /// Returns the first leaf [`PaneId`] bound to `target_session`, if any.
    pub fn find_pane_by_session(&self, target_session: &str) -> Option<PaneId> {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => (session_id.as_deref() == Some(target_session)).then_some(*pane_id),
            Self::Split { first, second, .. } => first
                .find_pane_by_session(target_session)
                .or_else(|| second.find_pane_by_session(target_session)),
        }
    }

    /// Splits leaf `target` along `axis`, creating `new_pane` as the second child.
    pub fn split_leaf(&mut self, target: PaneId, axis: SplitAxis, new_pane: PaneId) -> bool {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => {
                if *pane_id != target {
                    return false;
                }
                let existing = Self::Leaf {
                    pane_id: *pane_id,
                    session_id: session_id.take(),
                };
                let created = Self::Leaf {
                    pane_id: new_pane,
                    session_id: None,
                };
                *self = Self::Split {
                    axis,
                    ratio: DEFAULT_SPLIT_RATIO,
                    first: Box::new(existing),
                    second: Box::new(created),
                };
                true
            }
            Self::Split { first, second, .. } => {
                first.split_leaf(target, axis, new_pane)
                    || second.split_leaf(target, axis, new_pane)
            }
        }
    }

    fn remove_leaf_inner(&mut self, target: PaneId) -> RemoveLeafResult {
        match self {
            Self::Leaf { pane_id, .. } => {
                if *pane_id == target {
                    RemoveLeafResult::RemoveSelf
                } else {
                    RemoveLeafResult::NotFound
                }
            }
            Self::Split { first, second, .. } => match first.remove_leaf_inner(target) {
                RemoveLeafResult::Removed { new_focus } => RemoveLeafResult::Removed { new_focus },
                RemoveLeafResult::RemoveSelf => {
                    let placeholder = Self::Leaf {
                        pane_id: PaneId(0),
                        session_id: None,
                    };
                    let promoted = std::mem::replace(second.as_mut(), placeholder);
                    let new_focus = promoted.first_pane();
                    *self = promoted;
                    RemoveLeafResult::Removed { new_focus }
                }
                RemoveLeafResult::NotFound => match second.remove_leaf_inner(target) {
                    RemoveLeafResult::Removed { new_focus } => {
                        RemoveLeafResult::Removed { new_focus }
                    }
                    RemoveLeafResult::RemoveSelf => {
                        let placeholder = Self::Leaf {
                            pane_id: PaneId(0),
                            session_id: None,
                        };
                        let promoted = std::mem::replace(first.as_mut(), placeholder);
                        let new_focus = promoted.last_pane();
                        *self = promoted;
                        RemoveLeafResult::Removed { new_focus }
                    }
                    RemoveLeafResult::NotFound => RemoveLeafResult::NotFound,
                },
            },
        }
    }

    /// Updates the `ratio` of the [`SplitNode::Split`] located at `path`
    /// (`false` = `first`, `true` = `second`), clamping to `[0.15, 0.85]`.
    pub fn set_split_ratio(&mut self, path: &[bool], new_ratio: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if let Some((&go_second, rest)) = path.split_first() {
                    if go_second {
                        second.set_split_ratio(rest, new_ratio)
                    } else {
                        first.set_split_ratio(rest, new_ratio)
                    }
                } else {
                    *ratio = clamp_ratio(new_ratio);
                    true
                }
            }
        }
    }

    /// Clears every leaf whose `session_id` does not satisfy `keep`, returning cleared pane IDs.
    fn retain_sessions(&mut self, keep: &impl Fn(&str) -> bool, cleared: &mut Vec<PaneId>) {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => {
                if let Some(id) = session_id.as_deref()
                    && !keep(id)
                {
                    *session_id = None;
                    cleared.push(*pane_id);
                }
            }
            Self::Split { first, second, .. } => {
                first.retain_sessions(keep, cleared);
                second.retain_sessions(keep, cleared);
            }
        }
    }

    /// Normalizes ratios and trims empty session bindings recursively, ensuring unique `PaneId`s.
    fn normalize_ids(&mut self, seen_panes: &mut HashSet<PaneId>, next_pane_id: &mut u64) {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => {
                if pane_id.0 == 0 || !seen_panes.insert(*pane_id) {
                    let allocated = PaneId((*next_pane_id).max(1));
                    *next_pane_id = allocated.0.saturating_add(1);
                    seen_panes.insert(allocated);
                    *pane_id = allocated;
                } else {
                    *next_pane_id = (*next_pane_id).max(pane_id.0.saturating_add(1));
                }
                *session_id = session_id
                    .take()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
            }
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                *ratio = clamp_ratio(*ratio);
                first.normalize_ids(seen_panes, next_pane_id);
                second.normalize_ids(seen_panes, next_pane_id);
            }
        }
    }

    fn collect_rects(&self, x0: f32, y0: f32, x1: f32, y1: f32, out: &mut Vec<PaneRect>) {
        match self {
            Self::Leaf { pane_id, .. } => {
                out.push(PaneRect {
                    pane_id: *pane_id,
                    x0,
                    y0,
                    x1,
                    y1,
                });
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let r = clamp_ratio(*ratio);
                match axis {
                    SplitAxis::Horizontal => {
                        let mid = x0 + (x1 - x0) * r;
                        first.collect_rects(x0, y0, mid, y1, out);
                        second.collect_rects(mid, y0, x1, y1, out);
                    }
                    SplitAxis::Vertical => {
                        let mid = y0 + (y1 - y0) * r;
                        first.collect_rects(x0, y0, x1, mid, out);
                        second.collect_rects(x0, mid, x1, y1, out);
                    }
                }
            }
        }
    }

    fn find_geometric_neighbor(&self, from: PaneId, dir: NavDirection) -> Option<PaneId> {
        let mut rects = Vec::new();
        self.collect_rects(0.0, 0.0, 1.0, 1.0, &mut rects);

        let cur = rects.iter().copied().find(|rect| rect.pane_id == from)?;
        const EPS: f32 = 1e-4;
        let mut best: Option<(PaneId, bool, f32, f32, f32, f32)> = None;

        for cand in rects {
            if cand.pane_id == cur.pane_id {
                continue;
            }
            let (valid, primary_dist, overlap, cross_dist) = match dir {
                NavDirection::Right => {
                    let valid = cand.x0 >= cur.x1 - EPS;
                    let dist = (cand.x0 - cur.x1).max(0.0);
                    let overlap = (cur.y1.min(cand.y1) - cur.y0.max(cand.y0)).max(0.0);
                    let cross = (cand.center_y() - cur.center_y()).abs();
                    (valid, dist, overlap, cross)
                }
                NavDirection::Left => {
                    let valid = cand.x1 <= cur.x0 + EPS;
                    let dist = (cur.x0 - cand.x1).max(0.0);
                    let overlap = (cur.y1.min(cand.y1) - cur.y0.max(cand.y0)).max(0.0);
                    let cross = (cand.center_y() - cur.center_y()).abs();
                    (valid, dist, overlap, cross)
                }
                NavDirection::Down => {
                    let valid = cand.y0 >= cur.y1 - EPS;
                    let dist = (cand.y0 - cur.y1).max(0.0);
                    let overlap = (cur.x1.min(cand.x1) - cur.x0.max(cand.x0)).max(0.0);
                    let cross = (cand.center_x() - cur.center_x()).abs();
                    (valid, dist, overlap, cross)
                }
                NavDirection::Up => {
                    let valid = cand.y1 <= cur.y0 + EPS;
                    let dist = (cur.y0 - cand.y1).max(0.0);
                    let overlap = (cur.x1.min(cand.x1) - cur.x0.max(cand.x0)).max(0.0);
                    let cross = (cand.center_x() - cur.center_x()).abs();
                    (valid, dist, overlap, cross)
                }
            };
            if !valid {
                continue;
            }

            let has_overlap = overlap > EPS;
            let candidate_key = (
                cand.pane_id,
                has_overlap,
                primary_dist,
                cross_dist,
                cand.y0,
                cand.x0,
            );
            let is_better = match best {
                None => true,
                Some((_, b_ov, b_prim, b_cross, b_y0, b_x0)) => {
                    if has_overlap != b_ov {
                        has_overlap
                    } else if (primary_dist - b_prim).abs() > EPS {
                        primary_dist < b_prim
                    } else if (cross_dist - b_cross).abs() > EPS {
                        cross_dist < b_cross
                    } else if (cand.y0 - b_y0).abs() > EPS {
                        cand.y0 < b_y0
                    } else {
                        cand.x0 < b_x0
                    }
                }
            };
            if is_better {
                best = Some(candidate_key);
            }
        }

        best.map(|(pane_id, ..)| pane_id)
    }

    fn swap_leaves_inner(
        &mut self,
        a: PaneId,
        sess_a: &Option<String>,
        b: PaneId,
        sess_b: &Option<String>,
    ) {
        match self {
            Self::Leaf {
                pane_id,
                session_id,
            } => {
                if *pane_id == a {
                    *pane_id = b;
                    *session_id = sess_b.clone();
                } else if *pane_id == b {
                    *pane_id = a;
                    *session_id = sess_a.clone();
                }
            }
            Self::Split { first, second, .. } => {
                first.swap_leaves_inner(a, sess_a, b, sess_b);
                second.swap_leaves_inner(a, sess_a, b, sess_b);
            }
        }
    }

    /// Swaps leaf `a` and leaf `b` (including their `PaneId` and `session_id`) in place.
    pub fn swap_leaves(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b || !self.contains_pane(a) || !self.contains_pane(b) {
            return false;
        }
        let sess_a = self.session_for_pane(a).map(str::to_owned);
        let sess_b = self.session_for_pane(b).map(str::to_owned);
        self.swap_leaves_inner(a, &sess_a, b, &sess_b);
        true
    }

    /// Recursively resets every [`SplitNode::Split`] ratio in this subtree to `DEFAULT_SPLIT_RATIO`.
    pub fn equalize_ratios(&mut self) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                let mut changed = (*ratio - DEFAULT_SPLIT_RATIO).abs() > 1e-6;
                *ratio = DEFAULT_SPLIT_RATIO;
                changed |= first.equalize_ratios();
                changed |= second.equalize_ratios();
                changed
            }
        }
    }

    /// Adjusts the split ratio of the nearest parent [`SplitNode::Split`] containing `target`.
    ///
    /// Positive `delta` grows `target`'s side; negative `delta` shrinks it.
    fn adjust_parent_split_ratio(&mut self, target: PaneId, delta: f32) -> Option<bool> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if let Some(changed) = first.adjust_parent_split_ratio(target, delta) {
                    return Some(changed);
                }
                if let Some(changed) = second.adjust_parent_split_ratio(target, delta) {
                    return Some(changed);
                }
                let signed_delta = if first.contains_pane(target) {
                    delta
                } else if second.contains_pane(target) {
                    -delta
                } else {
                    return None;
                };
                let next = clamp_ratio(*ratio + signed_delta);
                let changed = (next - *ratio).abs() > 1e-6;
                *ratio = next;
                Some(changed)
            }
        }
    }
}

impl WorkspaceTab {
    /// Returns all leaf [`PaneId`]s in this tab in left-to-right / top-to-bottom order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.root.pane_ids()
    }

    /// Returns the number of leaf panes in this tab.
    pub fn pane_count(&self) -> usize {
        self.root.pane_count()
    }

    /// Returns the session ID bound to this tab's focused pane, if any.
    pub fn active_session_id(&self) -> Option<&str> {
        self.root.session_for_pane(self.focused_pane)
    }

    /// Validates `zoomed_pane` against the current split tree, clearing it if invalid or single-pane.
    fn validate_zoom(&mut self) {
        if let Some(zoomed) = self.zoomed_pane
            && (self.pane_count() <= 1 || !self.root.contains_pane(zoomed))
        {
            self.zoomed_pane = None;
        }
    }
}

impl WorkspaceSpace {
    /// Returns a reference to this Space's currently active [`WorkspaceTab`].
    pub fn active_tab(&self) -> &WorkspaceTab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &self.tabs[idx]
    }

    /// Returns a mutable reference to this Space's currently active [`WorkspaceTab`].
    pub fn active_tab_mut(&mut self) -> &mut WorkspaceTab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        self.active_tab = idx;
        &mut self.tabs[idx]
    }

    /// Returns all [`PaneId`]s across every tab in this Space.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        for tab in &self.tabs {
            tab.root.collect_pane_ids(&mut ids);
        }
        ids
    }

    /// Returns the total number of panes across every tab in this Space.
    pub fn pane_count(&self) -> usize {
        self.tabs.iter().map(WorkspaceTab::pane_count).sum()
    }

    /// Collects all session IDs bound across every tab and split pane in this Space.
    pub fn session_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for tab in &self.tabs {
            tab.root.collect_session_ids(&mut ids);
        }
        ids
    }

    /// Returns `true` if `pane_id` lives in any tab of this Space.
    pub fn contains_pane(&self, pane_id: PaneId) -> bool {
        self.tabs.iter().any(|tab| tab.root.contains_pane(pane_id))
    }

    /// Finds the first [`PaneId`] bound to `session_id` inside this Space, preferring its active tab.
    pub fn find_pane_by_session(&self, session_id: &str) -> Option<PaneId> {
        if let Some(pid) = self.active_tab().root.find_pane_by_session(session_id) {
            return Some(pid);
        }
        self.tabs
            .iter()
            .find_map(|tab| tab.root.find_pane_by_session(session_id))
    }
}

impl WorkspaceLayout {
    /// Collects session IDs bound in one tab of the active Space.
    pub fn session_ids_in_tab(&self, index: usize) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(tab) = self.active_space().tabs.get(index) {
            tab.root.collect_session_ids(&mut ids);
        }
        ids
    }

    /// Hides a session from the sidebar until explicitly reopened or focused.
    pub fn dismiss_sidebar_session(&mut self, session_id: impl Into<String>) {
        self.dismissed_sidebar_sessions.insert(session_id.into());
    }

    /// Makes an explicitly focused or newly attached session visible in the sidebar again.
    pub fn restore_sidebar_session(&mut self, session_id: &str) -> bool {
        self.dismissed_sidebar_sessions.remove(session_id)
    }

    /// Removes dismissals for IDs absent from an authoritative session list.
    pub fn retain_dismissed_sessions(&mut self, keep: impl Fn(&str) -> bool) -> bool {
        let before = self.dismissed_sidebar_sessions.len();
        self.dismissed_sidebar_sessions.retain(|id| keep(id));
        before != self.dismissed_sidebar_sessions.len()
    }

    /// Returns whether a session row is explicitly dismissed from the sidebar.
    pub fn is_sidebar_session_dismissed(&self, session_id: &str) -> bool {
        self.dismissed_sidebar_sessions.contains(session_id)
    }

    /// Dismisses IDs that no longer have an open pane reference.
    pub fn dismiss_unreferenced_sessions(&mut self, session_ids: impl IntoIterator<Item = String>) {
        for session_id in session_ids {
            if self.find_pane_by_session(&session_id).is_none() {
                self.dismiss_sidebar_session(session_id);
            }
        }
    }

    /// Closes a pane and dismisses its session from the sidebar only if no pane still uses it.
    pub fn close_pane_dismissing_sidebar(&mut self, pane_id: PaneId) -> ClosePaneOutcome {
        let session_id = self.session_for_pane(pane_id).map(str::to_owned);
        let outcome = self.close_pane(pane_id);
        if matches!(
            outcome,
            ClosePaneOutcome::ClosedPane { .. } | ClosePaneOutcome::ClosedTab { .. }
        ) {
            self.dismiss_unreferenced_sessions(session_id);
        }
        outcome
    }

    /// Force-closes a pane (bypassing pinned-tab protection) and dismisses its unreferenced session.
    pub fn force_close_pane_dismissing_sidebar(&mut self, pane_id: PaneId) -> ClosePaneOutcome {
        let session_id = self.session_for_pane(pane_id).map(str::to_owned);
        let outcome = self.close_pane_inner(pane_id, true);
        if matches!(
            outcome,
            ClosePaneOutcome::ClosedPane { .. } | ClosePaneOutcome::ClosedTab { .. }
        ) {
            self.dismiss_unreferenced_sessions(session_id);
        }
        outcome
    }

    /// Closes a tab and dismisses its sessions only when no other tab references them.
    pub fn close_tab_dismissing_sidebar(&mut self, index: usize) -> ClosePaneOutcome {
        let session_ids = self.session_ids_in_tab(index);
        let outcome = self.close_tab(index);
        if matches!(
            outcome,
            ClosePaneOutcome::ClosedPane { .. } | ClosePaneOutcome::ClosedTab { .. }
        ) {
            self.dismiss_unreferenced_sessions(session_ids);
        }
        outcome
    }

    /// Force-closes a tab (even if pinned) and dismisses its unreferenced sessions from the sidebar.
    pub fn force_close_tab_dismissing_sidebar(&mut self, index: usize) -> ClosePaneOutcome {
        let session_ids = self.session_ids_in_tab(index);
        let outcome = self.force_close_tab(index);
        if matches!(
            outcome,
            ClosePaneOutcome::ClosedPane { .. } | ClosePaneOutcome::ClosedTab { .. }
        ) {
            self.dismiss_unreferenced_sessions(session_ids);
        }
        outcome
    }

    /// Returns the effective terminal monospace font size in logical pixels (`[10.0, 24.0]`).
    pub fn effective_terminal_font_size(&self) -> f32 {
        self.terminal_font_size
            .map(crate::terminal::clamp_terminal_font_size)
            .unwrap_or(crate::terminal::TERMINAL_FONT_PX)
    }

    /// Sets or resets (`None`) the persisted terminal font size, returning `true` when changed.
    pub fn set_terminal_font_size(&mut self, size_px: Option<f32>) -> bool {
        let next = size_px.map(crate::terminal::clamp_terminal_font_size);
        let changed = match (self.terminal_font_size, next) {
            (None, None) => false,
            (Some(a), Some(b)) => (a - b).abs() > 0.01,
            _ => true,
        };
        if changed {
            self.terminal_font_size = next;
        }
        changed
    }

    /// Adjusts the terminal font size by `delta_px`, clamping to `[10.0, 24.0]`, and returns
    /// the resulting font size.
    pub fn zoom_terminal_font(&mut self, delta_px: f32) -> f32 {
        let next = crate::terminal::clamp_terminal_font_size(
            self.effective_terminal_font_size() + delta_px,
        );
        self.terminal_font_size = Some(next);
        next
    }

    /// Resets the persisted terminal font size back to the default (`13.0px`).
    pub fn reset_terminal_font_size(&mut self) -> f32 {
        self.terminal_font_size = None;
        crate::terminal::TERMINAL_FONT_PX
    }

    /// Clamps and enforces all structural invariants after deserialization or mutation.
    pub fn normalize(&mut self) {
        if !self.sidebar_width.is_finite() {
            self.sidebar_width = DEFAULT_SIDEBAR_WIDTH;
        } else {
            self.sidebar_width = self
                .sidebar_width
                .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        }
        self.terminal_font_size = self
            .terminal_font_size
            .map(crate::terminal::clamp_terminal_font_size);

        if self.spaces.is_empty() {
            let space_id = SpaceId::new(format!("space-{}", self.next_space_id.max(1)));
            self.next_space_id = self.next_space_id.max(1).saturating_add(1);
            let pane_id = PaneId(self.next_pane_id.max(1));
            self.next_pane_id = pane_id.0.saturating_add(1);
            let tab_id = self.next_tab_id.max(1);
            self.next_tab_id = tab_id.saturating_add(1);
            self.spaces.push(WorkspaceSpace {
                id: space_id,
                name: "Default".to_owned(),
                machine: None,
                default_cwd: None,
                tabs: vec![WorkspaceTab {
                    id: tab_id,
                    title: None,
                    pinned: false,
                    zoomed_pane: None,
                    root: SplitNode::Leaf {
                        pane_id,
                        session_id: None,
                    },
                    focused_pane: pane_id,
                }],
                active_tab: 0,
            });
        }

        let mut seen_spaces = HashSet::new();
        let mut seen_tabs = HashSet::new();
        let mut seen_panes = HashSet::new();
        let mut max_space_id = self.next_space_id.max(1);
        let mut max_tab_id = self.next_tab_id.max(1);
        let mut max_pane_id = self.next_pane_id.max(1);

        // First scan max existing IDs across ALL spaces and parked tabs so newly allocated
        // fallback IDs never collide.
        for space in &self.spaces {
            if let Some(num) = space
                .id
                .as_str()
                .trim()
                .strip_prefix("space-")
                .and_then(|rest| rest.parse::<u64>().ok())
            {
                max_space_id = max_space_id.max(num.saturating_add(1));
            }
            for tab in &space.tabs {
                max_tab_id = max_tab_id.max(tab.id.saturating_add(1));
                for pid in tab.root.pane_ids() {
                    max_pane_id = max_pane_id.max(pid.0.saturating_add(1));
                }
            }
        }
        for parked in &self.parked_tabs {
            max_tab_id = max_tab_id.max(parked.tab.id.saturating_add(1));
            for pid in parked.tab.root.pane_ids() {
                max_pane_id = max_pane_id.max(pid.0.saturating_add(1));
            }
        }
        self.next_space_id = max_space_id;
        self.next_tab_id = max_tab_id;
        self.next_pane_id = max_pane_id;

        for (space_idx, space) in self.spaces.iter_mut().enumerate() {
            let trimmed_id = space.id.as_str().trim().to_owned();
            if trimmed_id.is_empty() || !seen_spaces.insert(trimmed_id.clone()) {
                let mut candidate;
                loop {
                    let next = self.next_space_id.max(1);
                    self.next_space_id = next.saturating_add(1);
                    candidate = format!("space-{next}");
                    if seen_spaces.insert(candidate.clone()) {
                        break;
                    }
                }
                space.id = SpaceId::new(candidate);
            } else {
                space.id = SpaceId::new(trimmed_id);
            }

            let trimmed_name = space.name.trim();
            if trimmed_name.is_empty() {
                space.name = if space_idx == 0 {
                    "Default".to_owned()
                } else {
                    format!("Space {}", space_idx + 1)
                };
            } else if trimmed_name.len() != space.name.len() {
                space.name = trimmed_name.to_owned();
            }

            space.machine = space
                .machine
                .take()
                .map(|m| m.trim().to_owned())
                .filter(|m| !m.is_empty());
            space.default_cwd = space
                .default_cwd
                .take()
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty());

            if space.tabs.is_empty() {
                let pane_id = PaneId(self.next_pane_id.max(1));
                self.next_pane_id = pane_id.0.saturating_add(1);
                let tab_id = self.next_tab_id.max(1);
                self.next_tab_id = tab_id.saturating_add(1);
                space.tabs.push(WorkspaceTab {
                    id: tab_id,
                    title: None,
                    pinned: false,
                    zoomed_pane: None,
                    root: SplitNode::Leaf {
                        pane_id,
                        session_id: None,
                    },
                    focused_pane: pane_id,
                });
            }

            for tab in &mut space.tabs {
                if tab.id == 0 || !seen_tabs.insert(tab.id) {
                    tab.id = self.next_tab_id.max(1);
                    self.next_tab_id = tab.id.saturating_add(1);
                    seen_tabs.insert(tab.id);
                }
                tab.title = tab
                    .title
                    .take()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty());
                tab.root
                    .normalize_ids(&mut seen_panes, &mut self.next_pane_id);
                if !tab.root.contains_pane(tab.focused_pane) {
                    tab.focused_pane = tab.root.first_pane();
                }
                tab.validate_zoom();
            }

            if space.active_tab >= space.tabs.len() {
                space.active_tab = space.tabs.len() - 1;
            }
            // Enforce pinned-before-unpinned ordering while keeping active_tab tracking the same tab.
            let active_tab_id = space.tabs[space.active_tab].id;
            let mut pinned_tabs = Vec::new();
            let mut unpinned_tabs = Vec::new();
            for tab in space.tabs.drain(..) {
                if tab.pinned {
                    pinned_tabs.push(tab);
                } else {
                    unpinned_tabs.push(tab);
                }
            }
            space.tabs = pinned_tabs;
            space.tabs.extend(unpinned_tabs);
            if let Some(new_active) = space.tabs.iter().position(|t| t.id == active_tab_id) {
                space.active_tab = new_active;
            }
        }

        for parked in &mut self.parked_tabs {
            let trimmed_source = parked.source_space_id.as_str().trim().to_owned();
            if !trimmed_source.is_empty() {
                parked.source_space_id = SpaceId::new(trimmed_source);
            }
            if parked.tab.id == 0 || !seen_tabs.insert(parked.tab.id) {
                parked.tab.id = self.next_tab_id.max(1);
                self.next_tab_id = parked.tab.id.saturating_add(1);
                seen_tabs.insert(parked.tab.id);
            }
            parked.tab.title = parked
                .tab
                .title
                .take()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty());
            parked
                .tab
                .root
                .normalize_ids(&mut seen_panes, &mut self.next_pane_id);
            if !parked.tab.root.contains_pane(parked.tab.focused_pane) {
                parked.tab.focused_pane = parked.tab.root.first_pane();
            }
            parked.tab.validate_zoom();
        }

        if self.active_space >= self.spaces.len() {
            self.active_space = self.spaces.len() - 1;
        }

        self.active_team_tab = self
            .active_team_tab
            .take()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        self.dismissed_sidebar_sessions = std::mem::take(&mut self.dismissed_sidebar_sessions)
            .into_iter()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        self.parked_session_ids = std::mem::take(&mut self.parked_session_ids)
            .into_iter()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();

        for key in [
            "spaces",
            "active_space",
            "next_space_id",
            "tabs",
            "active_tab",
            "next_tab_id",
            "next_pane_id",
            "split",
            "split_enabled",
            "pane_mode",
            "focused_pane",
            "pane_sessions",
            "sidebar_width",
            "filter",
            "active_team_tab",
            "inspector_open",
            "dismissed_sidebar_sessions",
            "sidebar_visible",
            "compact_mode",
            "parked_tabs",
            "parked_session_ids",
        ] {
            self.extra.remove(key);
        }
    }

    fn alloc_space_id(&mut self) -> SpaceId {
        loop {
            let next = self.next_space_id.max(1);
            self.next_space_id = next.saturating_add(1);
            let candidate = SpaceId::new(format!("space-{next}"));
            if !self.spaces.iter().any(|s| s.id == candidate) {
                return candidate;
            }
        }
    }

    fn alloc_pane_id(&mut self) -> PaneId {
        let id = PaneId(self.next_pane_id.max(1));
        self.next_pane_id = id.0.saturating_add(1);
        id
    }

    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id.max(1);
        self.next_tab_id = id.saturating_add(1);
        id
    }

    /// Returns a reference to the currently active [`WorkspaceSpace`].
    pub fn active_space(&self) -> &WorkspaceSpace {
        let idx = self.active_space.min(self.spaces.len().saturating_sub(1));
        &self.spaces[idx]
    }

    /// Returns a mutable reference to the currently active [`WorkspaceSpace`].
    pub fn active_space_mut(&mut self) -> &mut WorkspaceSpace {
        if self.spaces.is_empty() {
            self.normalize();
        }
        let idx = self.active_space.min(self.spaces.len() - 1);
        self.active_space = idx;
        &mut self.spaces[idx]
    }

    /// Returns the stable [`SpaceId`] of the currently active Space.
    pub fn active_space_id(&self) -> &SpaceId {
        &self.active_space().id
    }

    /// Returns all workspace tabs belonging to the currently active Space.
    pub fn tabs(&self) -> &[WorkspaceTab] {
        &self.active_space().tabs
    }

    /// Returns the active tab index (`0..tabs().len()`) within the currently active Space.
    pub fn active_tab_index(&self) -> usize {
        let space = self.active_space();
        space.active_tab.min(space.tabs.len().saturating_sub(1))
    }

    /// Creates a new [`WorkspaceSpace`] with one fresh tab & empty leaf pane, switches
    /// `active_space` to it, and returns `(&WorkspaceSpace, initial_pane_id)`.
    ///
    /// Multiple distinct Spaces may share the exact same `default_cwd` — identity is always
    /// the generated [`SpaceId`], never `cwd`.
    pub fn create_space(
        &mut self,
        name: impl Into<String>,
        machine: Option<String>,
        default_cwd: Option<String>,
    ) -> (&WorkspaceSpace, PaneId) {
        let space_id = self.alloc_space_id();
        let tab_id = self.alloc_tab_id();
        let pane_id = self.alloc_pane_id();
        let raw_name = name.into();
        let clean_name = {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                format!("Space {}", self.spaces.len() + 1)
            } else {
                trimmed.to_owned()
            }
        };
        let clean_machine = machine
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        let clean_cwd = default_cwd
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());

        self.spaces.push(WorkspaceSpace {
            id: space_id,
            name: clean_name,
            machine: clean_machine,
            default_cwd: clean_cwd,
            tabs: vec![WorkspaceTab {
                id: tab_id,
                title: None,
                pinned: false,
                zoomed_pane: None,
                root: SplitNode::Leaf {
                    pane_id,
                    session_id: None,
                },
                focused_pane: pane_id,
            }],
            active_tab: 0,
        });
        let idx = self.spaces.len() - 1;
        self.active_space = idx;
        (&self.spaces[idx], pane_id)
    }

    /// Switches to the Space at `index` (`0..spaces.len()`), returning `true` if valid.
    pub fn select_space(&mut self, index: usize) -> bool {
        if index >= self.spaces.len() {
            return false;
        }
        self.active_space = index;
        true
    }

    /// Switches to the Space with matching `id`, returning `true` if found.
    pub fn select_space_by_id(&mut self, id: &SpaceId) -> bool {
        let Some(idx) = self.spaces.iter().position(|space| &space.id == id) else {
            return false;
        };
        self.active_space = idx;
        true
    }

    /// Renames the Space with `id`. Rejects empty or whitespace-only names (`false`).
    pub fn rename_space(&mut self, id: &SpaceId, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(space) = self.spaces.iter_mut().find(|space| &space.id == id) else {
            return false;
        };
        space.name = trimmed.to_owned();
        true
    }

    /// Moves the Space at `from_index` to `to_index`, keeping `active_space` pointing at
    /// the exact same [`SpaceId`] that was active before the reorder.
    pub fn reorder_space(&mut self, from_index: usize, to_index: usize) -> bool {
        if from_index >= self.spaces.len() || to_index >= self.spaces.len() {
            return false;
        }
        if from_index == to_index {
            return true;
        }
        let active_id = self.active_space().id.clone();
        let moved = self.spaces.remove(from_index);
        self.spaces.insert(to_index, moved);
        if let Some(new_active) = self.spaces.iter().position(|s| s.id == active_id) {
            self.active_space = new_active;
        }
        true
    }

    /// Deletes the Space with `id`, returning all of its detached [`PaneId`]s so the caller
    /// detaches panes without killing underlying daemon sessions.
    ///
    /// Returns [`CloseSpaceOutcome::CannotDeleteLast`] if it is the sole remaining Space.
    pub fn delete_space(&mut self, id: &SpaceId) -> CloseSpaceOutcome {
        let Some(idx) = self.spaces.iter().position(|space| &space.id == id) else {
            return CloseSpaceOutcome::NotFound;
        };
        if self.spaces.len() <= 1 {
            return CloseSpaceOutcome::CannotDeleteLast;
        }
        let removed = self.spaces.remove(idx);
        let detached = removed.pane_ids();
        if self.active_space >= self.spaces.len() {
            self.active_space = self.spaces.len() - 1;
        } else if idx < self.active_space {
            self.active_space = self.active_space.saturating_sub(1);
        }
        let new_focus = self.focused_pane_id();
        CloseSpaceOutcome::ClosedSpace {
            detached,
            new_active_space: self.active_space,
            new_focus,
        }
    }

    /// Returns the Space index owning `pane_id`, if any.
    pub fn space_for_pane(&self, pane_id: PaneId) -> Option<usize> {
        self.spaces
            .iter()
            .position(|space| space.contains_pane(pane_id))
    }

    /// Returns the Space index containing `session_id`, preferring the active Space first.
    pub fn space_for_session(&self, session_id: &str) -> Option<usize> {
        if self
            .active_space()
            .find_pane_by_session(session_id)
            .is_some()
        {
            return Some(self.active_space);
        }
        self.spaces
            .iter()
            .position(|space| space.find_pane_by_session(session_id).is_some())
    }

    /// Returns `(space_index, tab_index)` for `tab_id` across all Spaces.
    pub fn find_tab_by_id(&self, tab_id: u64) -> Option<(usize, usize)> {
        for (space_idx, space) in self.spaces.iter().enumerate() {
            if let Some(tab_idx) = space.tabs.iter().position(|tab| tab.id == tab_id) {
                return Some((space_idx, tab_idx));
            }
        }
        None
    }

    /// Returns a reference to the currently active [`WorkspaceTab`] in the active Space.
    pub fn active_tab(&self) -> &WorkspaceTab {
        self.active_space().active_tab()
    }

    /// Returns a mutable reference to the currently active [`WorkspaceTab`] in the active Space.
    pub fn active_tab_mut(&mut self) -> &mut WorkspaceTab {
        if self.spaces.is_empty() || self.active_space().tabs.is_empty() {
            self.normalize();
        }
        self.active_space_mut().active_tab_mut()
    }

    /// Returns the [`PaneId`] currently focused in the active Space's active tab.
    pub fn focused_pane_id(&self) -> PaneId {
        self.active_tab().focused_pane
    }

    /// Returns the session ID bound to the focused pane of the active Space's active tab, if any.
    pub fn active_session_id(&self) -> Option<&str> {
        self.active_tab().active_session_id()
    }

    /// Returns all [`PaneId`]s in the active Space's active tab in leaf order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.active_tab().pane_ids()
    }

    /// Returns all [`PaneId`]s across every Space and workspace tab.
    pub fn all_pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        for space in &self.spaces {
            for tab in &space.tabs {
                tab.root.collect_pane_ids(&mut ids);
            }
        }
        ids
    }

    /// Returns `true` if `pane_id` exists in any Space or workspace tab.
    pub fn contains_pane(&self, pane_id: PaneId) -> bool {
        self.spaces.iter().any(|space| space.contains_pane(pane_id))
    }

    /// Looks up the session ID currently bound to `pane_id` across all Spaces and tabs.
    pub fn session_for_pane(&self, pane_id: PaneId) -> Option<&str> {
        self.spaces.iter().find_map(|space| {
            space
                .tabs
                .iter()
                .find_map(|tab| tab.root.session_for_pane(pane_id))
        })
    }

    /// Finds the first [`PaneId`] bound to `session_id`, preferring the active Space/tab first,
    /// then scanning all other Spaces.
    pub fn find_pane_by_session(&self, session_id: &str) -> Option<PaneId> {
        if let Some(pid) = self.active_space().find_pane_by_session(session_id) {
            return Some(pid);
        }
        self.spaces
            .iter()
            .find_map(|space| space.find_pane_by_session(session_id))
    }

    /// Assigns `session_id` to the focused pane of the active Space's active tab.
    pub fn assign_session_to_focused(&mut self, session_id: Option<String>) {
        let focused = self.focused_pane_id();
        self.assign_session_to_pane(focused, session_id);
    }

    /// Assigns `session_id` to a specific `pane_id` in whichever Space & tab owns it.
    ///
    /// Mounting a session into a pane automatically removes it from [`Self::parked_session_ids`].
    pub fn assign_session_to_pane(&mut self, pane_id: PaneId, session_id: Option<String>) -> bool {
        let bound_id = session_id.clone();
        for space in &mut self.spaces {
            for tab in &mut space.tabs {
                if tab.root.set_session_for_pane(pane_id, session_id.clone()) {
                    if let Some(ref sid) = bound_id {
                        self.parked_session_ids.remove(sid.as_str());
                    }
                    return true;
                }
            }
        }
        false
    }

    /// Collects all session IDs currently mounted in any pane across all Spaces and tabs.
    pub fn mounted_session_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        for space in &self.spaces {
            for sid in space.session_ids() {
                ids.insert(sid);
            }
        }
        ids
    }

    /// Returns `true` when `session_id` is explicitly shelved in [`Self::parked_session_ids`].
    pub fn is_session_parked(&self, session_id: &str) -> bool {
        self.parked_session_ids.contains(session_id)
    }

    /// Parks (shelves) `session_id` out of any active panes WITHOUT terminating its OS process.
    ///
    /// Returns every [`PaneId`] that was detached from `session_id` (caller must detach from
    /// `AppBackend` without sending `Kill`):
    /// - If a bound pane is part of a multi-pane split tab, that split leaf is removed and its
    ///   sibling is promoted.
    /// - Else if its tab is unpinned and its Space has `> 1` tabs, that tab is closed.
    /// - Else (sole pane of sole tab, or pinned tab), the pane's `session_id` is cleared in place
    ///   so the Space keeps its `>= 1` tab invariant without closing the window.
    pub fn park_session(&mut self, session_id: &str) -> Vec<PaneId> {
        let trimmed = session_id.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        self.parked_session_ids.insert(trimmed.to_owned());
        self.dismissed_sidebar_sessions.remove(trimmed);

        let mut detached = Vec::new();
        while let Some(pane_id) = self.find_pane_by_session(trimmed) {
            match self.close_pane_inner(pane_id, false) {
                ClosePaneOutcome::ClosedPane { detached: d, .. }
                | ClosePaneOutcome::ClosedTab { detached: d, .. } => {
                    detached.extend(d);
                }
                ClosePaneOutcome::CloseWindow | ClosePaneOutcome::PinnedTabProtected => {
                    // Preserve the window / pinned tab while detaching the session from the pane.
                    self.assign_session_to_pane(pane_id, None);
                    detached.push(pane_id);
                    break;
                }
            }
        }
        detached
    }

    /// Removes `session_id` from [`Self::parked_session_ids`], returning `true` if it was parked.
    pub fn unpark_session(&mut self, session_id: &str) -> bool {
        self.parked_session_ids.remove(session_id)
    }

    /// Promotes a background/parked `session_id` into a newly opened tab in the active Space,
    /// focuses it, and returns `(tab_id, pane_id)`.
    pub fn promote_session_to_tab(&mut self, session_id: &str) -> (u64, PaneId) {
        self.parked_session_ids.remove(session_id);
        self.dismissed_sidebar_sessions.remove(session_id);
        let (tab_id, pane_id) = self.new_tab(None);
        self.assign_session_to_pane(pane_id, Some(session_id.to_owned()));
        (tab_id, pane_id)
    }

    /// Promotes a background/parked `session_id` into a new split pane beside/below the currently
    /// focused pane along `axis` WITHOUT destroying the focused pane, focuses the new pane, and
    /// returns its [`PaneId`].
    pub fn promote_session_to_split(&mut self, session_id: &str, axis: SplitAxis) -> PaneId {
        self.parked_session_ids.remove(session_id);
        self.dismissed_sidebar_sessions.remove(session_id);
        let new_pane = self.split_focused(axis);
        self.assign_session_to_pane(new_pane, Some(session_id.to_owned()));
        new_pane
    }

    /// Focuses `pane_id`, automatically switching `active_space` and `active_tab` if `pane_id`
    /// lives in another Space or tab.
    pub fn focus_pane(&mut self, pane_id: PaneId) -> bool {
        for (space_idx, space) in self.spaces.iter_mut().enumerate() {
            for (tab_idx, tab) in space.tabs.iter_mut().enumerate() {
                if tab.root.contains_pane(pane_id) {
                    if tab.zoomed_pane.is_some() && tab.zoomed_pane != Some(pane_id) {
                        tab.zoomed_pane = None;
                    }
                    tab.focused_pane = pane_id;
                    space.active_tab = tab_idx;
                    self.active_space = space_idx;
                    return true;
                }
            }
        }
        false
    }

    /// Splits the currently focused pane along `axis`, creating and focusing a new empty leaf pane.
    pub fn split_focused(&mut self, axis: SplitAxis) -> PaneId {
        let new_pane = self.alloc_pane_id();
        let tab = self.active_tab_mut();
        tab.zoomed_pane = None;
        let target = tab.focused_pane;
        if tab.root.split_leaf(target, axis, new_pane) {
            tab.focused_pane = new_pane;
            new_pane
        } else {
            // Fallback in case focused_pane was out of sync.
            let first = tab.root.first_pane();
            tab.root.split_leaf(first, axis, new_pane);
            tab.focused_pane = new_pane;
            new_pane
        }
    }

    /// Closes `pane_id`:
    /// - If its tab has > 1 pane: removes the leaf, promotes its sibling, and returns `ClosedPane`.
    /// - Else if its tab is pinned: returns `PinnedTabProtected` without closing.
    /// - Else if its Space has > 1 tab: removes that tab, clamps `active_tab`, and returns `ClosedTab`.
    /// - Else: returns `CloseWindow` without violating the `>= 1` tab per Space invariant.
    pub fn close_pane(&mut self, pane_id: PaneId) -> ClosePaneOutcome {
        self.close_pane_inner(pane_id, false)
    }

    fn close_pane_inner(&mut self, pane_id: PaneId, force: bool) -> ClosePaneOutcome {
        let mut location = None;
        'outer: for (space_idx, space) in self.spaces.iter().enumerate() {
            for (tab_idx, tab) in space.tabs.iter().enumerate() {
                if tab.root.contains_pane(pane_id) {
                    location = Some((space_idx, tab_idx));
                    break 'outer;
                }
            }
        }
        let Some((space_idx, tab_idx)) = location else {
            return ClosePaneOutcome::ClosedPane {
                detached: Vec::new(),
                new_focus: self.focused_pane_id(),
            };
        };

        if self.spaces[space_idx].tabs[tab_idx].pane_count() > 1 {
            let tab = &mut self.spaces[space_idx].tabs[tab_idx];
            match tab.root.remove_leaf_inner(pane_id) {
                RemoveLeafResult::Removed { new_focus } => {
                    if tab.focused_pane == pane_id || !tab.root.contains_pane(tab.focused_pane) {
                        tab.focused_pane = new_focus;
                    }
                    if tab.zoomed_pane == Some(pane_id) {
                        tab.zoomed_pane = None;
                    }
                    tab.validate_zoom();
                    let focus_now = self.focused_pane_id();
                    ClosePaneOutcome::ClosedPane {
                        detached: vec![pane_id],
                        new_focus: focus_now,
                    }
                }
                RemoveLeafResult::NotFound | RemoveLeafResult::RemoveSelf => {
                    ClosePaneOutcome::ClosedPane {
                        detached: Vec::new(),
                        new_focus: self.focused_pane_id(),
                    }
                }
            }
        } else {
            self.close_tab_in_space(space_idx, tab_idx, force)
        }
    }

    /// Creates a new workspace tab inside the active Space and switches its `active_tab` to it.
    pub fn new_tab(&mut self, title: Option<String>) -> (u64, PaneId) {
        let tab_id = self.alloc_tab_id();
        let pane_id = self.alloc_pane_id();
        let clean_title = title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        let space = self.active_space_mut();
        space.tabs.push(WorkspaceTab {
            id: tab_id,
            title: clean_title,
            pinned: false,
            zoomed_pane: None,
            root: SplitNode::Leaf {
                pane_id,
                session_id: None,
            },
            focused_pane: pane_id,
        });
        space.active_tab = space.tabs.len() - 1;
        (tab_id, pane_id)
    }

    fn close_tab_in_space(
        &mut self,
        space_idx: usize,
        index: usize,
        force: bool,
    ) -> ClosePaneOutcome {
        let Some(space) = self.spaces.get_mut(space_idx) else {
            return ClosePaneOutcome::ClosedPane {
                detached: Vec::new(),
                new_focus: self.focused_pane_id(),
            };
        };
        if index >= space.tabs.len() {
            return ClosePaneOutcome::ClosedPane {
                detached: Vec::new(),
                new_focus: self.focused_pane_id(),
            };
        }
        if !force && space.tabs[index].pinned {
            return ClosePaneOutcome::PinnedTabProtected;
        }
        if space.tabs.len() <= 1 {
            return ClosePaneOutcome::CloseWindow;
        }
        let removed = space.tabs.remove(index);
        let detached = removed.pane_ids();
        if space.active_tab >= space.tabs.len() {
            space.active_tab = space.tabs.len() - 1;
        } else if index < space.active_tab {
            space.active_tab = space.active_tab.saturating_sub(1);
        }
        let new_focus = self.focused_pane_id();
        ClosePaneOutcome::ClosedTab {
            detached,
            new_focus,
        }
    }

    /// Closes the workspace tab at `index` inside the active Space, returning all detached pane
    /// IDs, `PinnedTabProtected` if pinned, or `CloseWindow` if it is the last remaining tab.
    pub fn close_tab(&mut self, index: usize) -> ClosePaneOutcome {
        let space_idx = self.active_space.min(self.spaces.len().saturating_sub(1));
        self.close_tab_in_space(space_idx, index, false)
    }

    /// Force-closes the workspace tab at `index` inside the active Space even if pinned,
    /// returning `CloseWindow` if it is the sole remaining tab in that Space.
    pub fn force_close_tab(&mut self, index: usize) -> ClosePaneOutcome {
        let space_idx = self.active_space.min(self.spaces.len().saturating_sub(1));
        self.close_tab_in_space(space_idx, index, true)
    }

    /// Switches to workspace tab `index` (`0..tabs().len()`) within the active Space.
    pub fn select_tab(&mut self, index: usize) -> bool {
        let space = self.active_space_mut();
        if index >= space.tabs.len() {
            return false;
        }
        space.active_tab = index;
        true
    }

    /// Renames `tab_id` across any Space. Trims whitespace; `None` or whitespace-only resets
    /// the tab back to its automatic session-derived title.
    pub fn rename_tab(&mut self, tab_id: u64, new_title: Option<String>) -> bool {
        let clean = new_title
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        for space in &mut self.spaces {
            if let Some(tab) = space.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                tab.title = clean;
                return true;
            }
        }
        false
    }

    /// Reorders a tab within the active Space from `from_index` to `to_index`.
    ///
    /// Enforces the pinned-before-unpinned boundary (returns `false` if a move would cross
    /// between pinned and unpinned groups) and keeps `active_tab` tracking the same tab.
    pub fn reorder_tab(&mut self, from_index: usize, to_index: usize) -> bool {
        let space = self.active_space_mut();
        let len = space.tabs.len();
        if from_index >= len || to_index >= len {
            return false;
        }
        let pinned_count = space.tabs.iter().take_while(|t| t.pinned).count();
        let from_pinned = from_index < pinned_count;
        let to_pinned = to_index < pinned_count;
        if from_pinned != to_pinned {
            return false;
        }
        if from_index == to_index {
            return true;
        }
        let active_id = space.active_tab().id;
        let moved = space.tabs.remove(from_index);
        space.tabs.insert(to_index, moved);
        if let Some(new_active) = space.tabs.iter().position(|t| t.id == active_id) {
            space.active_tab = new_active;
        }
        true
    }

    /// Moves the currently active tab by `delta` (`-1` left, `+1` right) within its pinned/unpinned group.
    pub fn move_active_tab(&mut self, delta: isize) -> bool {
        let from = self.active_tab_index();
        let target = from as isize + delta;
        if target < 0 {
            return false;
        }
        self.reorder_tab(from, target as usize)
    }

    /// Toggles the `pinned` flag on `tab_id` and re-groups pinned tabs to the front of its Space
    /// while preserving `active_tab`. Returns `Some(new_pinned_state)` or `None` if not found.
    pub fn toggle_pin_tab(&mut self, tab_id: u64) -> Option<bool> {
        let (space_idx, tab_idx) = self.find_tab_by_id(tab_id)?;
        let space = &mut self.spaces[space_idx];
        let active_id = space.active_tab().id;
        let mut tab = space.tabs.remove(tab_idx);
        tab.pinned = !tab.pinned;
        let new_pinned = tab.pinned;

        let pinned_prefix = space.tabs.iter().take_while(|t| t.pinned).count();
        space.tabs.insert(pinned_prefix, tab);

        if let Some(new_active) = space.tabs.iter().position(|t| t.id == active_id) {
            space.active_tab = new_active;
        }
        Some(new_pinned)
    }

    /// Parks (stashes) `tab_id` out of the active tab strip into [`Self::parked_tabs`] while
    /// keeping its underlying daemon sessions alive.
    ///
    /// Rejects parking the last remaining tab of its Space with [`ParkTabOutcome::CannotParkLastTab`].
    pub fn park_tab(&mut self, tab_id: u64) -> ParkTabOutcome {
        self.park_tab_at(tab_id, wells_core::now_epoch_ms())
    }

    /// Parks `tab_id` with an explicit `parked_at_ms` timestamp (useful for deterministic tests).
    pub fn park_tab_at(&mut self, tab_id: u64, parked_at_ms: u64) -> ParkTabOutcome {
        let Some((space_idx, tab_idx)) = self.find_tab_by_id(tab_id) else {
            return ParkTabOutcome::NotFound;
        };
        if self.spaces[space_idx].tabs.len() <= 1 {
            return ParkTabOutcome::CannotParkLastTab;
        }
        let source_space_id = self.spaces[space_idx].id.clone();
        let removed = self.spaces[space_idx].tabs.remove(tab_idx);
        let detached = removed.pane_ids();
        let space = &mut self.spaces[space_idx];
        if space.active_tab >= space.tabs.len() {
            space.active_tab = space.tabs.len() - 1;
        } else if tab_idx < space.active_tab {
            space.active_tab = space.active_tab.saturating_sub(1);
        }
        self.parked_tabs.push(ParkedTab {
            tab: removed,
            source_space_id,
            parked_at_ms,
        });
        let new_focus = self.focused_pane_id();
        ParkTabOutcome::Parked {
            tab_id,
            detached,
            new_focus,
        }
    }

    /// Restores the parked tab at `index` from [`Self::parked_tabs`] into the active Space and selects it.
    pub fn unpark_tab(&mut self, index: usize) -> Option<(u64, PaneId)> {
        if index >= self.parked_tabs.len() {
            return None;
        }
        let mut parked = self.parked_tabs.remove(index);
        if !parked.tab.root.contains_pane(parked.tab.focused_pane) {
            parked.tab.focused_pane = parked.tab.root.first_pane();
        }
        parked.tab.validate_zoom();
        let tab_id = parked.tab.id;
        let focused_pane = parked.tab.focused_pane;
        let space = self.active_space_mut();
        let insert_idx = if parked.tab.pinned {
            space.tabs.iter().take_while(|t| t.pinned).count()
        } else {
            space.tabs.len()
        };
        space.tabs.insert(insert_idx, parked.tab);
        space.active_tab = insert_idx;
        Some((tab_id, focused_pane))
    }

    /// Moves `tab_id` to `target_space_id`, preserving its entire split tree and session bindings.
    ///
    /// If the moved tab was the sole remaining tab in its source Space, a fresh empty replacement
    /// tab is created in the source Space to preserve the `>= 1` tab per Space invariant.
    pub fn move_tab_to_space(&mut self, tab_id: u64, target_space_id: &SpaceId) -> MoveTabOutcome {
        let Some((src_space_idx, tab_idx)) = self.find_tab_by_id(tab_id) else {
            return MoveTabOutcome::NotFound;
        };
        let Some(dst_space_idx) = self
            .spaces
            .iter()
            .position(|space| &space.id == target_space_id)
        else {
            return MoveTabOutcome::NotFound;
        };
        if src_space_idx == dst_space_idx {
            return MoveTabOutcome::AlreadyInSpace;
        }

        let moved = self.spaces[src_space_idx].tabs.remove(tab_idx);
        let replacement_pane = if self.spaces[src_space_idx].tabs.is_empty() {
            let repl_tab_id = self.alloc_tab_id();
            let repl_pane_id = self.alloc_pane_id();
            self.spaces[src_space_idx].tabs.push(WorkspaceTab {
                id: repl_tab_id,
                title: None,
                pinned: false,
                zoomed_pane: None,
                root: SplitNode::Leaf {
                    pane_id: repl_pane_id,
                    session_id: None,
                },
                focused_pane: repl_pane_id,
            });
            self.spaces[src_space_idx].active_tab = 0;
            Some(repl_pane_id)
        } else {
            let src = &mut self.spaces[src_space_idx];
            if src.active_tab >= src.tabs.len() {
                src.active_tab = src.tabs.len() - 1;
            } else if tab_idx < src.active_tab {
                src.active_tab = src.active_tab.saturating_sub(1);
            }
            None
        };

        let dst = &mut self.spaces[dst_space_idx];
        let insert_idx = if moved.pinned {
            dst.tabs.iter().take_while(|t| t.pinned).count()
        } else {
            dst.tabs.len()
        };
        dst.tabs.insert(insert_idx, moved);
        dst.active_tab = insert_idx;
        self.active_space = dst_space_idx;

        let new_focus = self.focused_pane_id();
        MoveTabOutcome::Moved {
            tab_id,
            replacement_pane,
            new_focus,
        }
    }

    /// Toggles full-viewport zoom on the currently focused split pane while preserving the
    /// underlying split tree and ratios intact.
    ///
    /// Returns `Some(pane_id)` when entering zoom, or `None` when unzoomed or when the active
    /// tab has only a single pane.
    pub fn toggle_zoom_focused_pane(&mut self) -> Option<PaneId> {
        let tab = self.active_tab_mut();
        if tab.pane_count() <= 1 {
            tab.zoomed_pane = None;
            return None;
        }
        if tab.zoomed_pane == Some(tab.focused_pane) {
            tab.zoomed_pane = None;
            None
        } else {
            tab.zoomed_pane = Some(tab.focused_pane);
            tab.zoomed_pane
        }
    }

    /// Returns the currently zoomed [`PaneId`] of the active tab, if valid and active.
    pub fn zoomed_pane_id(&self) -> Option<PaneId> {
        let tab = self.active_tab();
        tab.zoomed_pane
            .filter(|&pid| tab.pane_count() > 1 && tab.root.contains_pane(pid))
    }

    /// Returns `true` when the active tab is currently displaying a zoomed split pane.
    pub fn is_active_tab_zoomed(&self) -> bool {
        self.zoomed_pane_id().is_some()
    }

    /// Swaps the focused pane with its geometric neighbor in `dir`, preserving all split ratios
    /// and keeping focus on the moved pane.
    pub fn swap_focused_pane(&mut self, dir: NavDirection) -> Option<(PaneId, PaneId)> {
        let tab = self.active_tab_mut();
        let focused = tab.focused_pane;
        let neighbor = tab.root.find_geometric_neighbor(focused, dir)?;
        if !tab.root.swap_leaves(focused, neighbor) {
            return None;
        }
        tab.zoomed_pane = None;
        tab.focused_pane = focused;
        Some((focused, neighbor))
    }

    /// Recursively resets all split ratios in the active tab to `0.5`, returning `true` if any
    /// split ratio changed.
    pub fn equalize_splits(&mut self) -> bool {
        self.active_tab_mut().root.equalize_ratios()
    }

    /// Adjusts the split ratio of the nearest parent split containing the focused pane by `delta`
    /// (positive grows the focused pane, negative shrinks it), clamped to `[0.15, 0.85]`.
    pub fn adjust_focused_split_ratio(&mut self, delta: f32) -> bool {
        if !delta.is_finite() || delta.abs() <= 1e-6 {
            return false;
        }
        let tab = self.active_tab_mut();
        let focused = tab.focused_pane;
        tab.root
            .adjust_parent_split_ratio(focused, delta)
            .unwrap_or(false)
    }

    /// Cycles pane focus within the active tab (`+1` for `⌘]`, `-1` for `⌘[`).
    pub fn cycle_focus(&mut self, delta: isize) -> PaneId {
        let tab = self.active_tab_mut();
        let panes = tab.pane_ids();
        if panes.is_empty() {
            return tab.focused_pane;
        }
        let cur_idx = panes
            .iter()
            .position(|&p| p == tab.focused_pane)
            .unwrap_or(0) as isize;
        let len = panes.len() as isize;
        let next_idx = ((cur_idx + delta).rem_euclid(len)) as usize;
        let next_pane = panes[next_idx];
        if next_pane != tab.focused_pane {
            tab.zoomed_pane = None;
        }
        tab.focused_pane = next_pane;
        tab.focused_pane
    }

    /// Moves focus within the active tab to the best geometric neighbor in `dir` (`⌘⌥Arrows`).
    pub fn navigate_focus(&mut self, dir: NavDirection) -> PaneId {
        let tab = self.active_tab_mut();
        if let Some(next_pane) = tab.root.find_geometric_neighbor(tab.focused_pane, dir) {
            if next_pane != tab.focused_pane {
                tab.zoomed_pane = None;
            }
            tab.focused_pane = next_pane;
        }
        tab.focused_pane
    }

    /// Updates the split `ratio` of the [`SplitNode::Split`] at `path` inside the active tab,
    /// clamping to `[MIN_SPLIT_RATIO, MAX_SPLIT_RATIO]`.
    pub fn set_split_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        self.active_tab_mut().root.set_split_ratio(path, ratio)
    }

    /// Clears `session_id` across ALL tabs and leaves without destroying any splits.
    ///
    /// Returns `true` if at least one pane binding was cleared.
    pub fn remove_session(&mut self, session_id: &str) -> bool {
        !self.remove_session_panes(session_id).is_empty()
    }

    /// Clears `session_id` across ALL tabs and leaves without destroying splits,
    /// returning the list of cleared [`PaneId`]s.
    pub fn remove_session_panes(&mut self, session_id: &str) -> Vec<PaneId> {
        self.retain_sessions(|bound| bound != session_id)
    }

    /// Clears any pane binding across ALL Spaces, tabs, and parked tabs where `keep(session_id)`
    /// returns `false`, returning the list of cleared active [`PaneId`]s.
    pub fn retain_sessions(&mut self, keep: impl Fn(&str) -> bool) -> Vec<PaneId> {
        let mut cleared = Vec::new();
        for space in &mut self.spaces {
            for tab in &mut space.tabs {
                tab.root.retain_sessions(&keep, &mut cleared);
            }
        }
        let mut parked_cleared = Vec::new();
        for parked in &mut self.parked_tabs {
            parked.tab.root.retain_sessions(&keep, &mut parked_cleared);
        }
        self.parked_session_ids.retain(|id| keep(id));
        cleared
    }

    /// Sets the active top Team filter (`None` = `All`).
    pub fn set_active_team_tab(&mut self, team_id: Option<String>) {
        self.active_team_tab = team_id
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
    }

    /// Toggles visibility of the right-side Agent Inspector panel.
    pub fn toggle_inspector(&mut self) {
        self.inspector_open = !self.inspector_open;
    }

    /// Resolves the default user layout file path (`~/.config/wells/layout.json`).
    pub fn default_layout_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        if home.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("wells")
                .join("layout.json"),
        )
    }

    /// Loads a layout from `path`.
    ///
    /// A missing file uses the default and may be created later (`persist = true`).
    /// Unreadable or invalid JSON stays in memory only (`persist = false`) so the next
    /// click does not overwrite the original bytes.
    pub fn load_from_path(path: &Path) -> LoadedLayout {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return LoadedLayout {
                    layout: Self::default(),
                    persist: true,
                };
            }
            Err(_) => {
                return LoadedLayout {
                    layout: Self::default(),
                    persist: false,
                };
            }
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(mut layout) => {
                layout.normalize();
                LoadedLayout {
                    layout,
                    persist: true,
                }
            }
            Err(_) => LoadedLayout {
                layout: Self::default(),
                persist: false,
            },
        }
    }

    /// Atomically saves this layout as pretty JSON to `path` using a sibling temporary file.
    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut normalized = self.clone();
        normalized.normalize();
        let json = serde_json::to_string_pretty(&normalized)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("layout.json");
        let tmp_name = format!(".{file_name}.tmp.{}", std::process::id());
        let tmp_path = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
            _ => PathBuf::from(tmp_name),
        };

        fs::write(&tmp_path, format!("{json}\n"))?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wells-layout-test-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn deep_recursive_splits_and_sibling_promotion_on_close() {
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        assert_eq!(p1, PaneId(1));
        layout.assign_session_to_focused(Some("s-1".into()));

        // Level 1: Split right -> [P1 | P2]
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        assert_eq!(p2, PaneId(2));
        assert_eq!(layout.focused_pane_id(), p2);
        layout.assign_session_to_focused(Some("s-2".into()));

        // Level 2: Split P2 down -> [P1 | (P2 / P3)]
        let p3 = layout.split_focused(SplitAxis::Vertical);
        assert_eq!(p3, PaneId(3));
        layout.assign_session_to_focused(Some("s-3".into()));

        // Level 3: Split P3 right -> [P1 | (P2 / (P3 | P4))]
        let p4 = layout.split_focused(SplitAxis::Horizontal);
        assert_eq!(p4, PaneId(4));
        layout.assign_session_to_focused(Some("s-4".into()));

        assert_eq!(layout.pane_ids(), vec![p1, p2, p3, p4]);
        assert_eq!(layout.session_for_pane(p1), Some("s-1"));
        assert_eq!(layout.session_for_pane(p4), Some("s-4"));

        // Close P4 -> promotes P3 to replace inner Horizontal split; focus returns to P3.
        assert_eq!(
            layout.close_pane(p4),
            ClosePaneOutcome::ClosedPane {
                detached: vec![p4],
                new_focus: p3,
            }
        );
        assert_eq!(layout.pane_ids(), vec![p1, p2, p3]);
        assert_eq!(layout.focused_pane_id(), p3);

        // Close P2 -> promotes P3 to replace right Vertical split.
        assert_eq!(
            layout.close_pane(p2),
            ClosePaneOutcome::ClosedPane {
                detached: vec![p2],
                new_focus: p3,
            }
        );
        assert_eq!(layout.pane_ids(), vec![p1, p3]);

        // Close P1 -> promotes P3 to root leaf.
        assert_eq!(
            layout.close_pane(p1),
            ClosePaneOutcome::ClosedPane {
                detached: vec![p1],
                new_focus: p3,
            }
        );
        assert_eq!(layout.pane_ids(), vec![p3]);

        // Closing the last pane of the last tab returns CloseWindow and preserves invariant.
        assert_eq!(layout.close_pane(p3), ClosePaneOutcome::CloseWindow);
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.pane_ids(), vec![p3]);
    }

    #[test]
    fn closing_active_pane_dismisses_only_last_workspace_reference_and_restores_explicitly() {
        let mut layout = WorkspaceLayout::default();
        let active = layout.focused_pane_id();
        layout.assign_session_to_focused(Some("s-original".into()));
        let other = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(other, Some("s-other".into()));
        let (_, other_tab_pane) = layout.new_tab(None);
        layout.assign_session_to_pane(other_tab_pane, Some("s-active".into()));

        // Cmd-W closes just the active pane; another tab still references the session.
        assert!(matches!(
            layout.close_pane_dismissing_sidebar(other),
            ClosePaneOutcome::ClosedPane { .. }
        ));
        assert!(!layout.is_sidebar_session_dismissed("s-active"));
        assert_eq!(layout.session_for_pane(active), Some("s-original"));

        // Closing the tab that contains the final reference dismisses the row.
        assert!(matches!(
            layout.close_tab_dismissing_sidebar(1),
            ClosePaneOutcome::ClosedTab { .. }
        ));
        assert!(layout.is_sidebar_session_dismissed("s-active"));
        assert_eq!(layout.session_for_pane(active), Some("s-original"));
        assert!(layout.restore_sidebar_session("s-active"));
        assert!(!layout.is_sidebar_session_dismissed("s-active"));
    }

    #[test]
    fn closing_session_pane_hides_its_row_without_closing_other_tabs() {
        let mut layout = WorkspaceLayout::default();
        let base = layout.focused_pane_id();
        layout.assign_session_to_pane(base, Some("s-base".into()));
        let active = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(active, Some("s-active".into()));
        let (_, other_tab_pane) = layout.new_tab(None);
        layout.assign_session_to_pane(other_tab_pane, Some("s-other-tab".into()));

        assert!(matches!(
            layout.close_pane_dismissing_sidebar(active),
            ClosePaneOutcome::ClosedPane { .. }
        ));
        assert!(layout.is_sidebar_session_dismissed("s-active"));
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.session_for_pane(base), Some("s-base"));
        assert_eq!(layout.session_for_pane(other_tab_pane), Some("s-other-tab"));
    }

    #[test]
    fn dismissed_sidebar_ids_round_trip_and_prune_from_authoritative_sessions() {
        let mut layout = WorkspaceLayout::default();
        layout.dismiss_sidebar_session("s-kept");
        layout.dismiss_sidebar_session("s-gone");
        let encoded = serde_json::to_string(&layout).expect("serialize layout");
        let mut decoded: WorkspaceLayout = serde_json::from_str(&encoded).expect("deserialize");
        assert!(decoded.is_sidebar_session_dismissed("s-kept"));
        assert!(decoded.retain_dismissed_sessions(|id| id == "s-kept"));
        assert!(decoded.is_sidebar_session_dismissed("s-kept"));
        assert!(!decoded.is_sidebar_session_dismissed("s-gone"));

        // Files written before the new field remain readable.
        let legacy: WorkspaceLayout =
            serde_json::from_str(r#"{"sidebar_width":280.0}"#).expect("deserialize old layout");
        assert!(legacy.dismissed_sidebar_sessions.is_empty());
    }

    #[test]
    fn workspace_tabs_create_select_close_and_cross_tab_focus() {
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_focused(Some("s-tab1".into()));

        let (t2_id, p2) = layout.new_tab(Some("Backend".into()));
        assert_eq!(t2_id, 2);
        assert_eq!(layout.active_tab_index(), 1);
        assert_eq!(layout.focused_pane_id(), p2);
        assert_eq!(layout.active_tab().title.as_deref(), Some("Backend"));
        layout.assign_session_to_focused(Some("s-tab2".into()));

        let p3 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_focused(Some("s-tab2-b".into()));
        assert_eq!(layout.all_pane_ids(), vec![p1, p2, p3]);

        // Focusing a pane in Tab 1 automatically switches active_tab to 0.
        assert!(layout.focus_pane(p1));
        assert_eq!(layout.active_tab_index(), 0);
        assert_eq!(layout.active_session_id(), Some("s-tab1"));

        // Selecting out-of-range tab returns false.
        assert!(!layout.select_tab(5));
        assert!(layout.select_tab(1));
        assert_eq!(layout.active_tab_index(), 1);

        // Closing Tab 2 detaches both P2 and P3 and returns focus to Tab 1's P1.
        assert_eq!(
            layout.close_tab(1),
            ClosePaneOutcome::ClosedTab {
                detached: vec![p2, p3],
                new_focus: p1,
            }
        );
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.active_tab_index(), 0);
        assert_eq!(layout.focused_pane_id(), p1);

        // Creating a second tab and closing its sole pane closes the tab.
        let (_, p4) = layout.new_tab(None);
        assert_eq!(
            layout.close_pane(p4),
            ClosePaneOutcome::ClosedTab {
                detached: vec![p4],
                new_focus: p1,
            }
        );
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.close_tab(0), ClosePaneOutcome::CloseWindow);
    }

    #[test]
    fn ratio_clamping_and_reset() {
        let mut layout = WorkspaceLayout::default();
        let _p2 = layout.split_focused(SplitAxis::Horizontal);
        let _p3 = layout.split_focused(SplitAxis::Vertical);

        // Root split ratio clamps to [0.15, 0.85].
        assert!(layout.set_split_ratio(&[], 0.01));
        match &layout.active_tab().root {
            SplitNode::Split { ratio, .. } => assert!((*ratio - MIN_SPLIT_RATIO).abs() < 1e-6),
            _ => panic!("expected root split"),
        }

        assert!(layout.set_split_ratio(&[], 0.99));
        match &layout.active_tab().root {
            SplitNode::Split { ratio, .. } => assert!((*ratio - MAX_SPLIT_RATIO).abs() < 1e-6),
            _ => panic!("expected root split"),
        }

        // Nested second branch ratio updates and resets to 0.5 cleanly.
        assert!(layout.set_split_ratio(&[true], 0.3));
        match &layout.active_tab().root {
            SplitNode::Split { second, .. } => match second.as_ref() {
                SplitNode::Split { ratio, .. } => assert!((*ratio - 0.3).abs() < 1e-6),
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected root split"),
        }

        assert!(layout.set_split_ratio(&[true], f32::NAN));
        match &layout.active_tab().root {
            SplitNode::Split { second, .. } => match second.as_ref() {
                SplitNode::Split { ratio, .. } => {
                    assert!((*ratio - DEFAULT_SPLIT_RATIO).abs() < 1e-6)
                }
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected root split"),
        }

        // Targeting a leaf returns false.
        assert!(!layout.set_split_ratio(&[false], 0.4));
    }

    #[test]
    fn cycle_focus_and_geometric_navigation_on_l_shape_and_grid() {
        // L-shaped 3-pane tree: P1 on left, P2 top-right, P3 bottom-right.
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        let p3 = layout.split_focused(SplitAxis::Vertical);

        // Cycle forward and backward wraps cleanly.
        layout.focus_pane(p1);
        assert_eq!(layout.cycle_focus(1), p2);
        assert_eq!(layout.cycle_focus(1), p3);
        assert_eq!(layout.cycle_focus(1), p1);
        assert_eq!(layout.cycle_focus(-1), p3);
        assert_eq!(layout.cycle_focus(-1), p2);

        // Geometric navigation on L-shape:
        layout.focus_pane(p1);
        assert_eq!(layout.navigate_focus(NavDirection::Left), p1);
        assert_eq!(layout.navigate_focus(NavDirection::Right), p2);
        assert_eq!(layout.navigate_focus(NavDirection::Down), p3);
        assert_eq!(layout.navigate_focus(NavDirection::Up), p2);
        assert_eq!(layout.navigate_focus(NavDirection::Down), p3);
        assert_eq!(layout.navigate_focus(NavDirection::Left), p1);

        // 4-pane 2x2 grid via splitting P1 vertically too -> [ (P1 / P4) | (P2 / P3) ].
        layout.focus_pane(p1);
        let p4 = layout.split_focused(SplitAxis::Vertical);
        // Layout is now: TL=p1, BL=p4, TR=p2, BR=p3.
        assert_eq!(layout.focused_pane_id(), p4);
        assert_eq!(layout.navigate_focus(NavDirection::Up), p1);
        assert_eq!(layout.navigate_focus(NavDirection::Right), p2);
        assert_eq!(layout.navigate_focus(NavDirection::Down), p3);
        assert_eq!(layout.navigate_focus(NavDirection::Left), p4);
    }

    #[test]
    fn remove_session_clears_across_all_tabs_without_destroying_splits() {
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(p1, Some("s-shared".into()));
        layout.assign_session_to_pane(p2, Some("s-keep".into()));

        let (_, p3) = layout.new_tab(None);
        layout.assign_session_to_pane(p3, Some("s-shared".into()));

        assert!(!layout.remove_session("s-missing"));
        assert!(layout.remove_session("s-shared"));

        assert_eq!(layout.session_for_pane(p1), None);
        assert_eq!(layout.session_for_pane(p2), Some("s-keep"));
        assert_eq!(layout.session_for_pane(p3), None);
        // Splits and tabs stay intact.
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.tabs()[0].pane_count(), 2);
    }

    #[test]
    fn f13_and_f20_layout_migration_preserves_sessions_and_unknown_fields() {
        let dir = unique_temp_dir("migrate-legacy");
        let path = dir.join("layout.json");

        // 1. F13 `"split": true` with 2 sessions & unknown extra fields.
        let f13_raw = r#"{
            "split": true,
            "focused_pane": 1,
            "pane_sessions": ["s-left", "s-right"],
            "sidebar_width": 290.0,
            "filter": "running",
            "theme": "midnight",
            "future": {"n": 42}
        }"#;
        fs::write(&path, f13_raw).expect("write f13");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);
        assert_eq!(loaded.layout.spaces.len(), 1);
        assert_eq!(loaded.layout.active_space().id, SpaceId::new("space-1"));
        assert_eq!(loaded.layout.active_space().name, "Default");
        assert_eq!(loaded.layout.tabs().len(), 1);
        assert_eq!(loaded.layout.pane_ids(), vec![PaneId(1), PaneId(2)]);
        assert_eq!(loaded.layout.focused_pane_id(), PaneId(2));
        assert_eq!(loaded.layout.session_for_pane(PaneId(1)), Some("s-left"));
        assert_eq!(loaded.layout.session_for_pane(PaneId(2)), Some("s-right"));
        assert_eq!(loaded.layout.filter, SessionFilter::Running);
        assert_eq!(
            loaded.layout.extra.get("theme").and_then(Value::as_str),
            Some("midnight")
        );
        assert!(!loaded.layout.extra.contains_key("split"));
        assert!(!loaded.layout.extra.contains_key("pane_sessions"));

        // 2. F13 `"split_enabled": true`.
        let split_enabled_raw = r#"{"split_enabled": true, "pane_sessions": ["s-only"]}"#;
        fs::write(&path, split_enabled_raw).expect("write split_enabled");
        let loaded2 = WorkspaceLayout::load_from_path(&path);
        assert!(loaded2.persist);
        assert_eq!(loaded2.layout.pane_ids(), vec![PaneId(1), PaneId(2)]);
        assert_eq!(loaded2.layout.session_for_pane(PaneId(1)), Some("s-only"));
        assert_eq!(loaded2.layout.session_for_pane(PaneId(2)), None);

        // 3. F20 `"pane_mode": "grid"` with 4 sessions, active_team_tab, inspector_open.
        let f20_grid_raw = r#"{
            "split": true,
            "pane_mode": "grid",
            "focused_pane": 3,
            "pane_sessions": ["s-0", "s-1", "s-2", "s-3"],
            "sidebar_width": 310.0,
            "filter": "attention",
            "active_team_tab": "team-alpha",
            "inspector_open": true
        }"#;
        fs::write(&path, f20_grid_raw).expect("write f20 grid");
        let loaded3 = WorkspaceLayout::load_from_path(&path);
        assert!(loaded3.persist);
        assert_eq!(
            loaded3.layout.pane_ids(),
            vec![PaneId(1), PaneId(2), PaneId(3), PaneId(4)]
        );
        assert_eq!(loaded3.layout.focused_pane_id(), PaneId(4));
        assert_eq!(loaded3.layout.active_session_id(), Some("s-3"));
        assert_eq!(
            loaded3.layout.active_team_tab.as_deref(),
            Some("team-alpha")
        );
        assert!(loaded3.layout.inspector_open);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v3_atomic_save_load_round_trip_and_corrupt_protection() {
        let dir = unique_temp_dir("roundtrip-v3");
        let path = dir.join("nested").join("layout.json");

        let mut layout = WorkspaceLayout::default();
        layout.assign_session_to_focused(Some("s-1".into()));
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(p2, Some("s-2".into()));
        layout.set_split_ratio(&[], 0.35);
        let (_, p3) = layout.new_tab(Some("Agents".into()));
        layout.assign_session_to_pane(p3, Some("s-3".into()));
        layout.inspector_open = true;
        layout.active_team_tab = Some("team-core".into());
        layout
            .extra
            .insert("custom_flag".into(), serde_json::json!(true));

        layout.save_to_path(&path).expect("atomic save");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);
        assert_eq!(loaded.layout, layout);

        // Corrupt JSON must not be overwritten (persist = false).
        let corrupt = dir.join("corrupt.json");
        let raw = b"{ invalid json !!!";
        fs::write(&corrupt, raw).expect("write corrupt");
        let corrupt_loaded = WorkspaceLayout::load_from_path(&corrupt);
        assert!(!corrupt_loaded.persist);
        assert_eq!(corrupt_loaded.layout, WorkspaceLayout::default());
        assert_eq!(fs::read(&corrupt).expect("reread"), raw);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_preferences_round_trip_and_legacy_defaults() {
        let legacy: WorkspaceLayout =
            serde_json::from_str(r#"{"sidebar_width":280,"filter":"all","inspector_open":false}"#)
                .expect("legacy layout defaults");
        assert!(legacy.sidebar_visible);
        assert!(!legacy.compact_mode);

        let layout = WorkspaceLayout {
            sidebar_visible: false,
            inspector_open: true,
            compact_mode: true,
            ..WorkspaceLayout::default()
        };
        let encoded = serde_json::to_string(&layout).expect("serialize preferences");
        let restored: WorkspaceLayout =
            serde_json::from_str(&encoded).expect("restore preferences");
        assert!(!restored.sidebar_visible);
        assert!(restored.inspector_open);
        assert!(restored.compact_mode);
    }

    #[test]
    fn session_filter_labels_cover_all_variants() {
        let labels: Vec<&str> = SessionFilter::ALL.iter().map(|f| f.label()).collect();
        assert_eq!(labels, vec!["All", "Attention", "Running", "Exited"]);
    }

    #[test]
    fn spaces_same_cwd_and_remote_machine_use_stable_ids() {
        let mut layout = WorkspaceLayout::default();
        assert_eq!(layout.spaces.len(), 1);
        assert_eq!(layout.active_space().id, SpaceId::new("space-1"));
        assert_eq!(layout.active_space().name, "Default");
        assert_eq!(layout.active_space().machine, None);

        let shared_cwd = "/work/wells".to_owned();
        let (s2_id, p2) = {
            let (space, pane) = layout.create_space("Feature Dev", None, Some(shared_cwd.clone()));
            (space.id.clone(), pane)
        };
        let (s3_id, p3) = {
            let (space, pane) = layout.create_space("Debug Shell", None, Some(shared_cwd.clone()));
            (space.id.clone(), pane)
        };
        let (s4_id, p4) = {
            let (space, pane) = layout.create_space(
                "GPU Box",
                Some("prod-gpu".to_owned()),
                Some("/srv/wells".to_owned()),
            );
            (space.id.clone(), pane)
        };

        // Stable distinct SpaceIds even when default_cwd is identical.
        assert_ne!(s2_id, s3_id);
        assert_ne!(s3_id, s4_id);
        assert_eq!(layout.spaces.len(), 4);
        assert_eq!(layout.active_space, 3);
        assert_eq!(
            layout.spaces[1].default_cwd.as_deref(),
            Some(shared_cwd.as_str())
        );
        assert_eq!(
            layout.spaces[2].default_cwd.as_deref(),
            Some(shared_cwd.as_str())
        );
        assert_eq!(layout.spaces[3].machine.as_deref(), Some("prod-gpu"));
        assert_eq!(layout.space_for_pane(p2), Some(1));
        assert_eq!(layout.space_for_pane(p3), Some(2));
        assert_eq!(layout.space_for_pane(p4), Some(3));

        // Bind independent sessions to each space and verify cross-space lookup & focus.
        assert!(layout.assign_session_to_pane(p2, Some("sess-feat".into())));
        assert!(layout.assign_session_to_pane(p3, Some("sess-debug".into())));
        assert!(layout.assign_session_to_pane(p4, Some("sess-remote".into())));
        assert_eq!(layout.space_for_session("sess-feat"), Some(1));
        assert_eq!(layout.space_for_session("sess-debug"), Some(2));
        assert_eq!(layout.space_for_session("sess-remote"), Some(3));

        // Focusing a pane in another space switches active_space automatically.
        assert!(layout.focus_pane(p2));
        assert_eq!(layout.active_space, 1);
        assert_eq!(layout.active_session_id(), Some("sess-feat"));

        // Removing a session clears it across non-active spaces too.
        assert!(layout.remove_session("sess-remote"));
        assert_eq!(layout.session_for_pane(p4), None);
        assert_eq!(layout.session_for_pane(p2), Some("sess-feat"));
    }

    #[test]
    fn space_rename_reorder_select_and_delete_invariants() {
        let mut layout = WorkspaceLayout::default();
        let s1 = layout.active_space().id.clone();
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s-1".into()));

        let (s2, p2) = {
            let (sp, p) = layout.create_space("Alpha", None, Some("/tmp/a".into()));
            (sp.id.clone(), p)
        };
        let p2_split = layout.split_focused(SplitAxis::Horizontal);
        let (_, p2_tab2) = layout.new_tab(Some("Logs".into()));
        layout.assign_session_to_pane(p2, Some("s-a1".into()));
        layout.assign_session_to_pane(p2_tab2, Some("s-a2".into()));

        let (s3, _p3) = {
            let (sp, p) = layout.create_space("Beta", Some("ssh-dev".into()), None);
            (sp.id.clone(), p)
        };

        // Rename rejects empty / whitespace-only names and unknown SpaceId.
        assert!(!layout.rename_space(&s2, ""));
        assert!(!layout.rename_space(&s2, "   \t "));
        assert!(!layout.rename_space(&SpaceId::new("missing"), "Valid"));
        assert!(layout.rename_space(&s2, "  Alpha Renamed  "));
        assert_eq!(layout.spaces[1].name, "Alpha Renamed");

        // Select by index and by ID.
        assert!(!layout.select_space(99));
        assert!(!layout.select_space_by_id(&SpaceId::new("nope")));
        assert!(layout.select_space_by_id(&s2));
        assert_eq!(layout.active_space, 1);
        assert_eq!(layout.active_space_id(), &s2);

        // Reorder preserves active_space tracking the currently selected Space!
        assert!(!layout.reorder_space(0, 10));
        assert!(layout.reorder_space(1, 1)); // no-op
        assert!(layout.reorder_space(1, 2)); // move active s2 from 1 -> 2
        assert_eq!(
            layout
                .spaces
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>(),
            vec![s1.clone(), s3.clone(), s2.clone()]
        );
        assert_eq!(layout.active_space, 2);
        assert_eq!(layout.active_space_id(), &s2);

        // Move non-active s1 past active s2 -> active_space shifts cleanly.
        assert!(layout.reorder_space(0, 2));
        assert_eq!(
            layout
                .spaces
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>(),
            vec![s3.clone(), s2.clone(), s1.clone()]
        );
        assert_eq!(layout.active_space, 1);
        assert_eq!(layout.active_space_id(), &s2);

        // Delete unknown space returns NotFound.
        assert_eq!(
            layout.delete_space(&SpaceId::new("unknown")),
            CloseSpaceOutcome::NotFound
        );

        // Delete s2 detaches all its panes across all its tabs & splits.
        assert_eq!(
            layout.delete_space(&s2),
            CloseSpaceOutcome::ClosedSpace {
                detached: vec![p2, p2_split, p2_tab2],
                new_active_space: 1,
                new_focus: p1,
            }
        );
        assert_eq!(layout.spaces.len(), 2);
        assert_eq!(layout.active_space_id(), &s1);

        // Delete s3 -> leaves only s1.
        assert!(matches!(
            layout.delete_space(&s3),
            CloseSpaceOutcome::ClosedSpace {
                new_active_space: 0,
                ..
            }
        ));
        assert_eq!(layout.spaces.len(), 1);
        assert_eq!(layout.active_space_id(), &s1);

        // Cannot delete the last remaining space!
        assert_eq!(
            layout.delete_space(&s1),
            CloseSpaceOutcome::CannotDeleteLast
        );
        assert_eq!(layout.spaces.len(), 1);
    }

    #[test]
    fn v3_layout_json_migrates_seamlessly_into_v4_default_space() {
        let dir = unique_temp_dir("migrate-v3-to-v4");
        let path = dir.join("layout.json");

        let v3_raw = r#"{
            "tabs": [
                {
                    "id": 1,
                    "title": "Main",
                    "root": {
                        "kind": "split",
                        "axis": "horizontal",
                        "ratio": 0.4,
                        "first": { "kind": "leaf", "pane_id": 1, "session_id": "s-main-1" },
                        "second": { "kind": "leaf", "pane_id": 2, "session_id": "s-main-2" }
                    },
                    "focused_pane": 2
                },
                {
                    "id": 2,
                    "title": "Agents",
                    "root": { "kind": "leaf", "pane_id": 3, "session_id": "s-agent-3" },
                    "focused_pane": 3
                }
            ],
            "active_tab": 1,
            "next_tab_id": 3,
            "next_pane_id": 4,
            "sidebar_width": 295.0,
            "filter": "attention",
            "active_team_tab": "team-x",
            "inspector_open": true,
            "dismissed_sidebar_sessions": ["s-old"],
            "sidebar_visible": false,
            "compact_mode": true,
            "future_v5_setting": { "enabled": true }
        }"#;
        fs::write(&path, v3_raw).expect("write v3 layout");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);

        let layout = loaded.layout;
        assert_eq!(layout.spaces.len(), 1);
        assert_eq!(layout.active_space, 0);
        assert_eq!(layout.active_space().id, SpaceId::new("space-1"));
        assert_eq!(layout.active_space().name, "Default");
        assert_eq!(layout.active_space().machine, None);
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.active_tab_index(), 1);
        assert_eq!(layout.active_tab().title.as_deref(), Some("Agents"));
        assert_eq!(layout.active_session_id(), Some("s-agent-3"));
        assert_eq!(layout.session_for_pane(PaneId(1)), Some("s-main-1"));
        assert_eq!(layout.session_for_pane(PaneId(2)), Some("s-main-2"));
        assert_eq!(layout.next_space_id, 2);
        assert_eq!(layout.next_tab_id, 3);
        assert_eq!(layout.next_pane_id, 4);
        assert!(layout.inspector_open);
        assert!(!layout.sidebar_visible);
        assert!(layout.compact_mode);
        assert!(layout.is_sidebar_session_dismissed("s-old"));
        assert_eq!(layout.active_team_tab.as_deref(), Some("team-x"));
        assert_eq!(
            layout
                .extra
                .get("future_v5_setting")
                .and_then(|v| v.get("enabled"))
                .and_then(Value::as_bool),
            Some(true)
        );
        assert!(!layout.extra.contains_key("tabs"));
        assert!(!layout.extra.contains_key("active_tab"));

        // Saving upgraded v4 layout round-trips identically with multi-space additions.
        let mut upgraded = layout;
        upgraded.create_space("Remote", Some("build-box".into()), Some("/srv/app".into()));
        upgraded.save_to_path(&path).expect("save v4 layout");
        let reloaded = WorkspaceLayout::load_from_path(&path);
        assert!(reloaded.persist);
        assert_eq!(reloaded.layout, upgraded);
        assert_eq!(reloaded.layout.spaces.len(), 2);
        assert_eq!(
            reloaded.layout.spaces[1].machine.as_deref(),
            Some("build-box")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tab_rename_pin_reorder_and_close_protection() {
        let mut layout = WorkspaceLayout::default();
        let t1 = layout.active_tab().id;
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s-1".into()));
        let (t2, p2) = layout.new_tab(Some("Logs".into()));
        layout.assign_session_to_pane(p2, Some("s-2".into()));
        let (t3, p3) = layout.new_tab(Some("Build".into()));
        layout.assign_session_to_pane(p3, Some("s-3".into()));

        // Rename trims whitespace, empty resets to auto title, unknown returns false.
        assert!(!layout.rename_tab(999, Some("Nope".into())));
        assert!(layout.rename_tab(t2, Some("  API Logs  ".into())));
        assert_eq!(layout.tabs()[1].title.as_deref(), Some("API Logs"));
        assert!(layout.rename_tab(t2, Some("   ".into())));
        assert_eq!(layout.tabs()[1].title, None);
        assert!(layout.rename_tab(t2, None));
        assert_eq!(layout.tabs()[1].title, None);

        // Pinning t3 moves it to front (index 0) and keeps active_tab tracking t3!
        assert_eq!(layout.active_tab().id, t3);
        assert_eq!(layout.toggle_pin_tab(999), None);
        assert_eq!(layout.toggle_pin_tab(t3), Some(true));
        assert_eq!(
            layout.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t3, t1, t2]
        );
        assert_eq!(layout.active_tab_index(), 0);
        assert_eq!(layout.active_tab().id, t3);
        assert!(layout.tabs()[0].pinned);

        // Pinning t2 places it right after t3 (index 1) while active_tab still tracks t3.
        assert_eq!(layout.toggle_pin_tab(t2), Some(true));
        assert_eq!(
            layout.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t3, t2, t1]
        );
        assert_eq!(layout.active_tab_index(), 0);
        assert_eq!(layout.active_tab().id, t3);

        // Reorder respects pinned-before-unpinned boundary!
        assert!(!layout.reorder_tab(0, 2)); // cannot drag pinned into unpinned zone
        assert!(!layout.reorder_tab(2, 0)); // cannot drag unpinned into pinned zone
        assert!(!layout.reorder_tab(0, 99)); // out of bounds
        assert!(layout.reorder_tab(0, 0)); // no-op
        // Reordering within pinned zone succeeds and preserves active_tab tracking t3.
        assert!(layout.reorder_tab(0, 1));
        assert_eq!(
            layout.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t2, t3, t1]
        );
        assert_eq!(layout.active_tab_index(), 1);
        assert_eq!(layout.active_tab().id, t3);

        // Pinned tab cannot be accidentally closed by close_tab or close_pane on its sole pane!
        assert_eq!(layout.close_tab(1), ClosePaneOutcome::PinnedTabProtected);
        assert_eq!(layout.close_pane(p3), ClosePaneOutcome::PinnedTabProtected);
        assert_eq!(layout.tabs().len(), 3);
        assert!(!layout.is_sidebar_session_dismissed("s-3"));

        // Splitting inside a pinned tab still allows closing the extra split pane,
        // while protecting the final pane of the pinned tab.
        let p3_split = layout.split_focused(SplitAxis::Horizontal);
        assert_eq!(
            layout.close_pane(p3_split),
            ClosePaneOutcome::ClosedPane {
                detached: vec![p3_split],
                new_focus: p3,
            }
        );
        assert_eq!(layout.close_pane(p3), ClosePaneOutcome::PinnedTabProtected);

        // Explicit force_close_tab closes even a pinned tab cleanly.
        assert_eq!(
            layout.force_close_tab(1),
            ClosePaneOutcome::ClosedTab {
                detached: vec![p3],
                new_focus: p1,
            }
        );
        assert_eq!(
            layout.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t2, t1]
        );

        // Unpinning t2 moves it into unpinned group and allows normal close_tab.
        assert_eq!(layout.toggle_pin_tab(t2), Some(false));
        assert!(!layout.tabs()[0].pinned);
        assert_eq!(
            layout.close_tab(0),
            ClosePaneOutcome::ClosedTab {
                detached: vec![p2],
                new_focus: p1,
            }
        );
        assert_eq!(layout.tabs().len(), 1);
    }

    #[test]
    fn tab_park_and_unpark_round_trip_and_last_tab_guard() {
        let mut layout = WorkspaceLayout::default();
        let t1 = layout.active_tab().id;
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s-main".into()));

        // Cannot park the sole remaining tab of a Space.
        assert_eq!(
            layout.park_tab_at(t1, 1000),
            ParkTabOutcome::CannotParkLastTab
        );
        assert_eq!(layout.park_tab_at(999, 1000), ParkTabOutcome::NotFound);
        assert!(layout.parked_tabs.is_empty());

        // Create a second tab with a split tree and park it.
        let (t2, p2) = layout.new_tab(Some("Refactor".into()));
        layout.assign_session_to_pane(p2, Some("s-ref-1".into()));
        let p3 = layout.split_focused(SplitAxis::Vertical);
        layout.assign_session_to_pane(p3, Some("s-ref-2".into()));
        layout.set_split_ratio(&[], 0.35);

        assert_eq!(
            layout.park_tab_at(t2, 12_345),
            ParkTabOutcome::Parked {
                tab_id: t2,
                detached: vec![p2, p3],
                new_focus: p1,
            }
        );
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.active_tab().id, t1);
        assert_eq!(layout.parked_tabs.len(), 1);
        assert_eq!(layout.parked_tabs[0].parked_at_ms, 12_345);
        assert_eq!(
            layout.parked_tabs[0].source_space_id,
            SpaceId::new("space-1")
        );
        assert_eq!(layout.parked_tabs[0].tab.title.as_deref(), Some("Refactor"));
        assert_eq!(layout.parked_tabs[0].tab.pane_ids(), vec![p2, p3]);

        // Unparking out of bounds returns None.
        assert_eq!(layout.unpark_tab(5), None);

        // Unparking restores the entire split tree, ratio, title, and session bindings into the active Space!
        assert_eq!(layout.unpark_tab(0), Some((t2, p3)));
        assert!(layout.parked_tabs.is_empty());
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.active_tab().id, t2);
        assert_eq!(layout.active_tab().title.as_deref(), Some("Refactor"));
        assert_eq!(layout.focused_pane_id(), p3);
        assert_eq!(layout.session_for_pane(p2), Some("s-ref-1"));
        assert_eq!(layout.session_for_pane(p3), Some("s-ref-2"));
        match &layout.active_tab().root {
            SplitNode::Split { ratio, .. } => assert!((*ratio - 0.35).abs() < 1e-6),
            _ => panic!("expected split ratio preserved across park/unpark"),
        }
    }

    #[test]
    fn move_tab_to_space_preserves_split_tree_and_space_invariants() {
        let mut layout = WorkspaceLayout::default();
        let space1_id = layout.active_space().id.clone();
        let t1 = layout.active_tab().id;
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s-a".into()));
        let p1_split = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(p1_split, Some("s-b".into()));
        layout.rename_tab(t1, Some("Pair".into()));

        let (space2_id, _p2) = {
            let (sp, p) = layout.create_space("Backend", None, Some("/tmp/backend".into()));
            (sp.id.clone(), p)
        };

        // Unknown tab or unknown target space returns NotFound; same space returns AlreadyInSpace.
        assert_eq!(
            layout.move_tab_to_space(999, &space2_id),
            MoveTabOutcome::NotFound
        );
        assert_eq!(
            layout.move_tab_to_space(t1, &SpaceId::new("missing")),
            MoveTabOutcome::NotFound
        );
        assert_eq!(
            layout.move_tab_to_space(t1, &space1_id),
            MoveTabOutcome::AlreadyInSpace
        );

        // Moving space1's sole tab creates a replacement leaf tab in space1 so invariant (>=1 tab) holds!
        let outcome = layout.move_tab_to_space(t1, &space2_id);
        let replacement_pane = match outcome {
            MoveTabOutcome::Moved {
                tab_id,
                replacement_pane: Some(repl),
                new_focus,
            } => {
                assert_eq!(tab_id, t1);
                assert_eq!(new_focus, p1_split);
                repl
            }
            other => panic!("expected Moved with replacement_pane, got {other:?}"),
        };

        assert_eq!(layout.spaces[0].tabs.len(), 1);
        assert_eq!(
            layout.spaces[0].active_tab().pane_ids(),
            vec![replacement_pane]
        );
        assert_eq!(layout.spaces[1].tabs.len(), 2);
        assert_eq!(layout.active_space_id(), &space2_id);
        assert_eq!(layout.active_tab().id, t1);
        assert_eq!(layout.active_tab().title.as_deref(), Some("Pair"));
        assert_eq!(layout.active_tab().pane_ids(), vec![p1, p1_split]);
        assert_eq!(layout.session_for_pane(p1), Some("s-a"));
        assert_eq!(layout.session_for_pane(p1_split), Some("s-b"));

        // Moving from a space with 2 tabs produces replacement_pane = None.
        assert_eq!(
            layout.move_tab_to_space(t1, &space1_id),
            MoveTabOutcome::Moved {
                tab_id: t1,
                replacement_pane: None,
                new_focus: p1_split,
            }
        );
        assert_eq!(layout.spaces[0].tabs.len(), 2);
        assert_eq!(layout.spaces[1].tabs.len(), 1);
        assert_eq!(layout.active_space_id(), &space1_id);
    }

    #[test]
    fn pane_zoom_toggle_restore_and_auto_clear_on_close_or_focus() {
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();

        // Single-pane tab cannot zoom.
        assert_eq!(layout.toggle_zoom_focused_pane(), None);
        assert!(!layout.is_active_tab_zoomed());

        // Split into 2 panes with custom ratio 0.35 -> zoom p2 -> ratio & tree stay intact!
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        layout.set_split_ratio(&[], 0.35);
        assert_eq!(layout.toggle_zoom_focused_pane(), Some(p2));
        assert!(layout.is_active_tab_zoomed());
        assert_eq!(layout.zoomed_pane_id(), Some(p2));
        assert_eq!(layout.pane_ids(), vec![p1, p2]);

        // Toggle zoom again restores unzoomed view with exact 0.35 ratio preserved.
        assert_eq!(layout.toggle_zoom_focused_pane(), None);
        assert!(!layout.is_active_tab_zoomed());
        match &layout.active_tab().root {
            SplitNode::Split { ratio, .. } => assert!((*ratio - 0.35).abs() < 1e-6),
            _ => panic!("expected split ratio preserved after unzoom"),
        }

        // Re-zoom p2, then navigate focus to p1 -> zoom clears cleanly so p1 is visible.
        assert_eq!(layout.toggle_zoom_focused_pane(), Some(p2));
        assert_eq!(layout.navigate_focus(NavDirection::Left), p1);
        assert!(!layout.is_active_tab_zoomed());

        // Zoom p1, then close p1 -> zoom clears cleanly as p2 becomes sole pane.
        assert_eq!(layout.toggle_zoom_focused_pane(), Some(p1));
        assert!(matches!(
            layout.close_pane(p1),
            ClosePaneOutcome::ClosedPane { .. }
        ));
        assert_eq!(layout.active_tab().zoomed_pane, None);
        assert!(!layout.is_active_tab_zoomed());
    }

    #[test]
    fn swap_focused_pane_all_directions_equalize_and_keyboard_resize() {
        // Build 2x2 grid: TL=p1(s1), BL=p4(s4), TR=p2(s2), BR=p3(s3).
        let mut layout = WorkspaceLayout::default();
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s1".into()));
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(p2, Some("s2".into()));
        let p3 = layout.split_focused(SplitAxis::Vertical);
        layout.assign_session_to_pane(p3, Some("s3".into()));
        layout.focus_pane(p1);
        let p4 = layout.split_focused(SplitAxis::Vertical);
        layout.assign_session_to_pane(p4, Some("s4".into()));

        // Initial leaf order: [p1, p4, p2, p3].
        assert_eq!(layout.pane_ids(), vec![p1, p4, p2, p3]);

        // Focus p1 (TL): cannot swap Left or Up.
        layout.focus_pane(p1);
        assert_eq!(layout.swap_focused_pane(NavDirection::Left), None);
        assert_eq!(layout.swap_focused_pane(NavDirection::Up), None);

        // Swap Right: p1 swaps with p2 (TR) -> [p2, p4, p1, p3], focus remains p1 (now TR).
        assert_eq!(
            layout.swap_focused_pane(NavDirection::Right),
            Some((p1, p2))
        );
        assert_eq!(layout.pane_ids(), vec![p2, p4, p1, p3]);
        assert_eq!(layout.focused_pane_id(), p1);
        assert_eq!(layout.session_for_pane(p1), Some("s1"));
        assert_eq!(layout.session_for_pane(p2), Some("s2"));

        // Swap Down: p1 (TR) swaps with p3 (BR) -> [p2, p4, p3, p1], focus remains p1 (now BR).
        assert_eq!(layout.swap_focused_pane(NavDirection::Down), Some((p1, p3)));
        assert_eq!(layout.pane_ids(), vec![p2, p4, p3, p1]);
        assert_eq!(layout.focused_pane_id(), p1);

        // Swap Left: p1 (BR) swaps with p4 (BL) -> [p2, p1, p3, p4].
        assert_eq!(layout.swap_focused_pane(NavDirection::Left), Some((p1, p4)));
        assert_eq!(layout.pane_ids(), vec![p2, p1, p3, p4]);
        assert_eq!(layout.focused_pane_id(), p1);

        // Swap Up: p1 (BL) swaps with p2 (TL) -> [p1, p2, p3, p4] (back in TL!).
        assert_eq!(layout.swap_focused_pane(NavDirection::Up), Some((p1, p2)));
        assert_eq!(layout.pane_ids(), vec![p1, p2, p3, p4]);
        assert_eq!(layout.focused_pane_id(), p1);

        // Keyboard split ratio resize grows & shrinks nearest parent split and clamps [0.15, 0.85].
        assert!(!layout.adjust_focused_split_ratio(0.0));
        assert!(!layout.adjust_focused_split_ratio(f32::NAN));
        assert!(layout.adjust_focused_split_ratio(0.2)); // p1 is `first` of left vertical split -> 0.7
        match &layout.active_tab().root {
            SplitNode::Split { first, .. } => match first.as_ref() {
                SplitNode::Split { ratio, .. } => assert!((*ratio - 0.7).abs() < 1e-6),
                _ => panic!("expected left vertical split"),
            },
            _ => panic!("expected root horizontal split"),
        }
        // Clamp at MAX_SPLIT_RATIO (0.85).
        assert!(layout.adjust_focused_split_ratio(0.5));
        assert!(!layout.adjust_focused_split_ratio(0.1)); // already at clamp boundary
        // Focus p2 (second child of left vertical split): growing p2 decreases `ratio` toward 0.15!
        layout.focus_pane(p2);
        assert!(layout.adjust_focused_split_ratio(0.8)); // clamps to MIN_SPLIT_RATIO (0.15)
        match &layout.active_tab().root {
            SplitNode::Split { first, .. } => match first.as_ref() {
                SplitNode::Split { ratio, .. } => {
                    assert!((*ratio - MIN_SPLIT_RATIO).abs() < 1e-6)
                }
                _ => panic!("expected left vertical split"),
            },
            _ => panic!("expected root horizontal split"),
        }

        // Skew root and right splits too, then equalize_splits() resets EVERY split to 0.5!
        assert!(layout.set_split_ratio(&[], 0.25));
        assert!(layout.set_split_ratio(&[true], 0.8));
        assert!(layout.equalize_splits());
        // Second call is idempotent (no ratios changed).
        assert!(!layout.equalize_splits());
        match &layout.active_tab().root {
            SplitNode::Split {
                ratio,
                first,
                second,
                ..
            } => {
                assert!((*ratio - DEFAULT_SPLIT_RATIO).abs() < 1e-6);
                match first.as_ref() {
                    SplitNode::Split { ratio, .. } => {
                        assert!((*ratio - DEFAULT_SPLIT_RATIO).abs() < 1e-6)
                    }
                    _ => panic!("expected first split"),
                }
                match second.as_ref() {
                    SplitNode::Split { ratio, .. } => {
                        assert!((*ratio - DEFAULT_SPLIT_RATIO).abs() < 1e-6)
                    }
                    _ => panic!("expected second split"),
                }
            }
            _ => panic!("expected root split"),
        }
    }

    #[test]
    fn f28_layout_json_persistence_and_backwards_compatibility() {
        let dir = unique_temp_dir("f28-roundtrip");
        let path = dir.join("layout.json");

        // 1. Existing v4 layout JSON without `pinned`, `zoomed_pane`, or `parked_tabs` loads cleanly.
        let v4_without_f28 = r#"{
            "spaces": [
                {
                    "id": "space-1",
                    "name": "Default",
                    "tabs": [
                        {
                            "id": 1,
                            "title": "Main",
                            "root": { "kind": "leaf", "pane_id": 1, "session_id": "s-1" },
                            "focused_pane": 1
                        }
                    ],
                    "active_tab": 0
                }
            ],
            "active_space": 0,
            "next_space_id": 2,
            "next_tab_id": 2,
            "next_pane_id": 2,
            "sidebar_width": 280.0,
            "filter": "all",
            "sidebar_visible": true
        }"#;
        fs::write(&path, v4_without_f28).expect("write v4 baseline");
        let loaded_v4 = WorkspaceLayout::load_from_path(&path);
        assert!(loaded_v4.persist);
        assert!(!loaded_v4.layout.active_tab().pinned);
        assert_eq!(loaded_v4.layout.active_tab().zoomed_pane, None);
        assert!(loaded_v4.layout.parked_tabs.is_empty());

        // 2. Full F28 state (pinned tab, zoomed split pane, parked tab) round-trips identically.
        let mut layout = WorkspaceLayout::default();
        let t1 = layout.active_tab().id;
        let p1 = layout.focused_pane_id();
        layout.assign_session_to_pane(p1, Some("s-pin".into()));
        let p2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(p2, Some("s-pin-2".into()));
        layout.rename_tab(t1, Some("Pinned Work".into()));
        assert_eq!(layout.toggle_pin_tab(t1), Some(true));
        assert_eq!(layout.toggle_zoom_focused_pane(), Some(p2));

        let (t2, p3) = layout.new_tab(Some("Parked Job".into()));
        layout.assign_session_to_pane(p3, Some("s-parked".into()));
        assert!(matches!(
            layout.park_tab_at(t2, 555_000),
            ParkTabOutcome::Parked { .. }
        ));

        layout.save_to_path(&path).expect("save f28 layout");
        let reloaded = WorkspaceLayout::load_from_path(&path);
        assert!(reloaded.persist);
        assert_eq!(reloaded.layout, layout);
        assert!(reloaded.layout.active_tab().pinned);
        assert_eq!(reloaded.layout.active_tab().zoomed_pane, Some(p2));
        assert_eq!(reloaded.layout.parked_tabs.len(), 1);
        assert_eq!(
            reloaded.layout.parked_tabs[0].tab.title.as_deref(),
            Some("Parked Job")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn f31_terminal_font_size_persists_clamps_and_stays_backwards_compatible() {
        let dir = std::env::temp_dir().join(format!(
            "wells-layout-f31-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("layout.json");

        let mut layout = WorkspaceLayout::default();
        assert_eq!(
            layout.effective_terminal_font_size(),
            crate::terminal::TERMINAL_FONT_PX
        );
        assert_eq!(layout.terminal_font_size, None);

        // Zoom in / out / clamping.
        assert_eq!(layout.zoom_terminal_font(1.0), 14.0);
        assert_eq!(layout.terminal_font_size, Some(14.0));
        assert_eq!(layout.zoom_terminal_font(50.0), 24.0);
        assert_eq!(layout.zoom_terminal_font(-50.0), 10.0);
        assert_eq!(layout.reset_terminal_font_size(), 13.0);
        assert_eq!(layout.terminal_font_size, None);

        // Persist custom font size and reload.
        layout.set_terminal_font_size(Some(16.0));
        layout
            .save_to_path(&path)
            .expect("save layout with font size");
        let reloaded = WorkspaceLayout::load_from_path(&path);
        assert!(reloaded.persist);
        assert_eq!(reloaded.layout.terminal_font_size, Some(16.0));
        assert_eq!(reloaded.layout.effective_terminal_font_size(), 16.0);

        // Out-of-range value in JSON is clamped safely during normalize.
        let out_of_range = serde_json::json!({
            "terminal_font_size": 99.0,
            "sidebar_width": 280.0,
            "filter": "all",
            "sidebar_visible": true
        });
        fs::write(&path, out_of_range.to_string()).expect("write out of range");
        let clamped = WorkspaceLayout::load_from_path(&path);
        assert!(clamped.persist);
        assert_eq!(clamped.layout.terminal_font_size, Some(24.0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn f29_park_unpark_promote_and_layout_persistence_roundtrip() {
        let mut layout = WorkspaceLayout::default();
        let pane1 = layout.focused_pane_id();
        layout.assign_session_to_pane(pane1, Some("s-main".to_owned()));
        let pane2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(pane2, Some("s-worker".to_owned()));
        assert_eq!(layout.mounted_session_ids().len(), 2);

        // 1. Park a session from a split pane: collapses split cleanly, detaches pane2, marks parked.
        let detached = layout.park_session("s-worker");
        assert_eq!(detached, vec![pane2]);
        assert!(layout.is_session_parked("s-worker"));
        assert!(layout.find_pane_by_session("s-worker").is_none());
        assert_eq!(layout.active_tab().pane_count(), 1);
        assert_eq!(layout.session_for_pane(pane1), Some("s-main"));

        // 2. Park the sole session of the sole tab: clears binding in place without losing the tab.
        let detached_main = layout.park_session("s-main");
        assert_eq!(detached_main, vec![pane1]);
        assert!(layout.is_session_parked("s-main"));
        assert_eq!(layout.tabs().len(), 1);
        assert_eq!(layout.session_for_pane(pane1), None);

        // 3. Persistence round-trip + backwards-compatibility without `parked_session_ids`.
        let serialized = serde_json::to_string(&layout).expect("serialize layout");
        assert!(serialized.contains("parked_session_ids"));
        let deserialized: WorkspaceLayout =
            serde_json::from_str(&serialized).expect("deserialize layout with parked_session_ids");
        assert!(deserialized.is_session_parked("s-worker"));
        assert!(deserialized.is_session_parked("s-main"));

        let legacy_json = serde_json::json!({
            "sidebar_width": 280.0,
            "filter": "all",
            "sidebar_visible": true
        });
        let legacy: WorkspaceLayout =
            serde_json::from_value(legacy_json).expect("legacy layout without parked_session_ids");
        assert!(legacy.parked_session_ids.is_empty());

        // 4. Promote to Tab unparks and opens a focused new tab.
        layout.assign_session_to_pane(pane1, Some("s-main".to_owned()));
        assert!(!layout.is_session_parked("s-main"));
        let (_, promoted_tab_pane) = layout.promote_session_to_tab("s-worker");
        assert!(!layout.is_session_parked("s-worker"));
        assert_eq!(layout.tabs().len(), 2);
        assert_eq!(layout.focused_pane_id(), promoted_tab_pane);
        assert_eq!(layout.active_session_id(), Some("s-worker"));

        // 5. Promote to Split splits focused pane without destroying existing pane.
        let split_pane = layout.promote_session_to_split("s-bg-3", SplitAxis::Horizontal);
        assert_eq!(layout.active_tab().pane_count(), 2);
        assert_eq!(layout.session_for_pane(promoted_tab_pane), Some("s-worker"));
        assert_eq!(layout.session_for_pane(split_pane), Some("s-bg-3"));
        assert_eq!(layout.focused_pane_id(), split_pane);

        // 6. Parking blank string is a no-op; retain_sessions prunes vanished parked sessions.
        assert!(layout.park_session("   ").is_empty());
        layout.park_session("s-gone");
        assert!(layout.is_session_parked("s-gone"));
        layout.retain_sessions(|id| id != "s-gone");
        assert!(!layout.is_session_parked("s-gone"));
    }
}

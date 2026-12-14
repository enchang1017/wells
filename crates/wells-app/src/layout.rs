//! Serializable recursive split-tree & workspace tab layout (`~/.config/wells/layout.json`)
//! for `wells-app` (ADR-0013).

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
}

/// Native workspace tab holding an independent recursive [`SplitNode`] tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceTab {
    /// Stable tab identifier.
    pub id: u64,
    /// Optional explicit user title (falls back to focused session name or `Tab N`).
    #[serde(default)]
    pub title: Option<String>,
    /// Root of this tab's recursive split tree.
    pub root: SplitNode,
    /// Currently focused leaf pane within this tab.
    pub focused_pane: PaneId,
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
/// Supports arbitrary recursive split trees and native workspace tabs, with seamless
/// backwards-compatible migration from legacy F13/F20 `layout.json` files (`pane_mode`,
/// `pane_sessions`, `split`, `split_enabled`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkspaceLayout {
    /// Ordered workspace tabs (invariant: always `>= 1` tab).
    pub tabs: Vec<WorkspaceTab>,
    /// Index of the currently active tab (`0..tabs.len()`).
    pub active_tab: usize,
    /// Next tab ID to allocate.
    pub next_tab_id: u64,
    /// Next pane ID to allocate.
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
            tabs: vec![WorkspaceTab {
                id: 1,
                title: None,
                root: SplitNode::Leaf {
                    pane_id: initial_pane,
                    session_id: None,
                },
                focused_pane: initial_pane,
            }],
            active_tab: 0,
            next_tab_id: 2,
            next_pane_id: 2,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
            active_team_tab: None,
            inspector_open: false,
            dismissed_sidebar_sessions: HashSet::new(),
            sidebar_visible: true,
            compact_mode: false,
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
    tabs: Option<Vec<WorkspaceTab>>,
    active_tab: usize,
    next_tab_id: Option<u64>,
    next_pane_id: Option<u64>,
    // Legacy F13/F20 fields for automatic migration:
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
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Default for RawWorkspaceLayout {
    fn default() -> Self {
        Self {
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

        let mut layout = Self {
            tabs,
            active_tab,
            next_tab_id,
            next_pane_id,
            sidebar_width: raw.sidebar_width,
            filter: raw.filter,
            active_team_tab: raw.active_team_tab,
            inspector_open: raw.inspector_open,
            dismissed_sidebar_sessions: raw.dismissed_sidebar_sessions,
            sidebar_visible: raw.sidebar_visible,
            compact_mode: raw.compact_mode,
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
}

impl WorkspaceLayout {
    /// Collects session IDs bound in one tab.
    pub fn session_ids_in_tab(&self, index: usize) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(tab) = self.tabs.get(index) {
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
        self.dismiss_unreferenced_sessions(session_id);
        outcome
    }

    /// Closes a tab and dismisses its sessions only when no other tab references them.
    pub fn close_tab_dismissing_sidebar(&mut self, index: usize) -> ClosePaneOutcome {
        let session_ids = self.session_ids_in_tab(index);
        let outcome = self.close_tab(index);
        self.dismiss_unreferenced_sessions(session_ids);
        outcome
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

        if self.tabs.is_empty() {
            let pane_id = PaneId(self.next_pane_id.max(1));
            self.next_pane_id = pane_id.0.saturating_add(1);
            let tab_id = self.next_tab_id.max(1);
            self.next_tab_id = tab_id.saturating_add(1);
            self.tabs.push(WorkspaceTab {
                id: tab_id,
                title: None,
                root: SplitNode::Leaf {
                    pane_id,
                    session_id: None,
                },
                focused_pane: pane_id,
            });
        }

        let mut seen_tabs = HashSet::new();
        let mut seen_panes = HashSet::new();
        let mut max_tab_id = self.next_tab_id.max(1);
        let mut max_pane_id = self.next_pane_id.max(1);

        // First scan max existing IDs so newly allocated fallback IDs never collide.
        for tab in &self.tabs {
            max_tab_id = max_tab_id.max(tab.id.saturating_add(1));
            for pid in tab.root.pane_ids() {
                max_pane_id = max_pane_id.max(pid.0.saturating_add(1));
            }
        }
        self.next_tab_id = max_tab_id;
        self.next_pane_id = max_pane_id;

        for tab in &mut self.tabs {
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
        }

        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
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

        for key in [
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
        ] {
            self.extra.remove(key);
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

    /// Returns a reference to the currently active [`WorkspaceTab`].
    pub fn active_tab(&self) -> &WorkspaceTab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &self.tabs[idx]
    }

    /// Returns a mutable reference to the currently active [`WorkspaceTab`].
    pub fn active_tab_mut(&mut self) -> &mut WorkspaceTab {
        if self.tabs.is_empty() {
            self.normalize();
        }
        let idx = self.active_tab.min(self.tabs.len() - 1);
        self.active_tab = idx;
        &mut self.tabs[idx]
    }

    /// Returns the [`PaneId`] currently focused in the active tab.
    pub fn focused_pane_id(&self) -> PaneId {
        self.active_tab().focused_pane
    }

    /// Returns the session ID bound to the focused pane of the active tab, if any.
    pub fn active_session_id(&self) -> Option<&str> {
        self.active_tab().active_session_id()
    }

    /// Returns all [`PaneId`]s in the active tab in left-to-right / top-to-bottom leaf order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.active_tab().pane_ids()
    }

    /// Returns all [`PaneId`]s across every workspace tab.
    pub fn all_pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        for tab in &self.tabs {
            tab.root.collect_pane_ids(&mut ids);
        }
        ids
    }

    /// Returns `true` if `pane_id` exists in any workspace tab.
    pub fn contains_pane(&self, pane_id: PaneId) -> bool {
        self.tabs.iter().any(|tab| tab.root.contains_pane(pane_id))
    }

    /// Looks up the session ID currently bound to `pane_id` across all tabs.
    pub fn session_for_pane(&self, pane_id: PaneId) -> Option<&str> {
        self.tabs
            .iter()
            .find_map(|tab| tab.root.session_for_pane(pane_id))
    }

    /// Finds the first [`PaneId`] bound to `session_id`, preferring the active tab first.
    pub fn find_pane_by_session(&self, session_id: &str) -> Option<PaneId> {
        if let Some(pid) = self.active_tab().root.find_pane_by_session(session_id) {
            return Some(pid);
        }
        self.tabs
            .iter()
            .find_map(|tab| tab.root.find_pane_by_session(session_id))
    }

    /// Assigns `session_id` to the focused pane of the active tab.
    pub fn assign_session_to_focused(&mut self, session_id: Option<String>) {
        let focused = self.focused_pane_id();
        self.assign_session_to_pane(focused, session_id);
    }

    /// Assigns `session_id` to a specific `pane_id` in whichever tab owns it.
    pub fn assign_session_to_pane(&mut self, pane_id: PaneId, session_id: Option<String>) -> bool {
        for tab in &mut self.tabs {
            if tab.root.set_session_for_pane(pane_id, session_id.clone()) {
                return true;
            }
        }
        false
    }

    /// Focuses `pane_id`, switching `active_tab` automatically if `pane_id` lives in another tab.
    pub fn focus_pane(&mut self, pane_id: PaneId) -> bool {
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            if tab.root.contains_pane(pane_id) {
                tab.focused_pane = pane_id;
                self.active_tab = idx;
                return true;
            }
        }
        false
    }

    /// Splits the currently focused pane along `axis`, creating and focusing a new empty leaf pane.
    pub fn split_focused(&mut self, axis: SplitAxis) -> PaneId {
        let new_pane = self.alloc_pane_id();
        let tab = self.active_tab_mut();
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
    /// - Else if `tabs.len() > 1`: removes that tab, clamps `active_tab`, and returns `ClosedTab`.
    /// - Else: returns `CloseWindow` without violating the `>= 1` tab invariant.
    pub fn close_pane(&mut self, pane_id: PaneId) -> ClosePaneOutcome {
        let Some(tab_idx) = self
            .tabs
            .iter()
            .position(|tab| tab.root.contains_pane(pane_id))
        else {
            return ClosePaneOutcome::ClosedPane {
                detached: Vec::new(),
                new_focus: self.focused_pane_id(),
            };
        };

        if self.tabs[tab_idx].pane_count() > 1 {
            let tab = &mut self.tabs[tab_idx];
            match tab.root.remove_leaf_inner(pane_id) {
                RemoveLeafResult::Removed { new_focus } => {
                    if tab.focused_pane == pane_id || !tab.root.contains_pane(tab.focused_pane) {
                        tab.focused_pane = new_focus;
                    }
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
            self.close_tab(tab_idx)
        }
    }

    /// Creates a new workspace tab with one leaf pane and switches `active_tab` to it.
    pub fn new_tab(&mut self, title: Option<String>) -> (u64, PaneId) {
        let tab_id = self.alloc_tab_id();
        let pane_id = self.alloc_pane_id();
        let clean_title = title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        self.tabs.push(WorkspaceTab {
            id: tab_id,
            title: clean_title,
            root: SplitNode::Leaf {
                pane_id,
                session_id: None,
            },
            focused_pane: pane_id,
        });
        self.active_tab = self.tabs.len() - 1;
        (tab_id, pane_id)
    }

    /// Closes the workspace tab at `index`, returning all detached pane IDs or `CloseWindow`
    /// if it is the last remaining tab.
    pub fn close_tab(&mut self, index: usize) -> ClosePaneOutcome {
        if index >= self.tabs.len() {
            return ClosePaneOutcome::ClosedPane {
                detached: Vec::new(),
                new_focus: self.focused_pane_id(),
            };
        }
        if self.tabs.len() <= 1 {
            return ClosePaneOutcome::CloseWindow;
        }
        let removed = self.tabs.remove(index);
        let detached = removed.pane_ids();
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if index < self.active_tab {
            self.active_tab = self.active_tab.saturating_sub(1);
        }
        let new_focus = self.focused_pane_id();
        ClosePaneOutcome::ClosedTab {
            detached,
            new_focus,
        }
    }

    /// Switches to workspace tab `index` (`0..tabs.len()`), returning `true` if changed or valid.
    pub fn select_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        self.active_tab = index;
        true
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
        tab.focused_pane = panes[next_idx];
        tab.focused_pane
    }

    /// Moves focus within the active tab to the best geometric neighbor in `dir` (`⌘⌥Arrows`).
    pub fn navigate_focus(&mut self, dir: NavDirection) -> PaneId {
        let tab = self.active_tab_mut();
        let mut rects = Vec::new();
        tab.root.collect_rects(0.0, 0.0, 1.0, 1.0, &mut rects);

        let Some(cur) = rects
            .iter()
            .copied()
            .find(|rect| rect.pane_id == tab.focused_pane)
        else {
            return tab.focused_pane;
        };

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

        if let Some((next_pane, ..)) = best {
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

    /// Clears any pane binding across ALL tabs where `keep(session_id)` returns `false`,
    /// returning the list of cleared [`PaneId`]s.
    pub fn retain_sessions(&mut self, keep: impl Fn(&str) -> bool) -> Vec<PaneId> {
        let mut cleared = Vec::new();
        for tab in &mut self.tabs {
            tab.root.retain_sessions(&keep, &mut cleared);
        }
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
        assert_eq!(layout.tabs.len(), 1);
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
        assert_eq!(layout.tabs.len(), 2);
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
        assert_eq!(layout.active_tab, 1);
        assert_eq!(layout.focused_pane_id(), p2);
        assert_eq!(layout.active_tab().title.as_deref(), Some("Backend"));
        layout.assign_session_to_focused(Some("s-tab2".into()));

        let p3 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_focused(Some("s-tab2-b".into()));
        assert_eq!(layout.all_pane_ids(), vec![p1, p2, p3]);

        // Focusing a pane in Tab 1 automatically switches active_tab to 0.
        assert!(layout.focus_pane(p1));
        assert_eq!(layout.active_tab, 0);
        assert_eq!(layout.active_session_id(), Some("s-tab1"));

        // Selecting out-of-range tab returns false.
        assert!(!layout.select_tab(5));
        assert!(layout.select_tab(1));
        assert_eq!(layout.active_tab, 1);

        // Closing Tab 2 detaches both P2 and P3 and returns focus to Tab 1's P1.
        assert_eq!(
            layout.close_tab(1),
            ClosePaneOutcome::ClosedTab {
                detached: vec![p2, p3],
                new_focus: p1,
            }
        );
        assert_eq!(layout.tabs.len(), 1);
        assert_eq!(layout.active_tab, 0);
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
        assert_eq!(layout.tabs.len(), 1);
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
        assert_eq!(layout.tabs.len(), 2);
        assert_eq!(layout.tabs[0].pane_count(), 2);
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
        assert_eq!(loaded.layout.tabs.len(), 1);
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
}

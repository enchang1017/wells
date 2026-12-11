//! Serializable workspace layout model (`~/.config/wells/layout.json`) for `wells-app`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// Maximum number of terminal panes supported simultaneously (`2x2 Grid`).
pub const MAX_PANES: usize = 4;

/// Default sidebar width in logical pixels.
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 280.0;
/// Minimum allowed sidebar width in logical pixels.
pub const MIN_SIDEBAR_WIDTH: f32 = 180.0;
/// Maximum allowed sidebar width in logical pixels.
pub const MAX_SIDEBAR_WIDTH: f32 = 480.0;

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

/// Multi-pane workspace arrangement mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneMode {
    /// Single full-size terminal pane (`1`).
    #[default]
    Single,
    /// Side-by-side 2-pane split (`2`).
    Split,
    /// 2x2 4-pane grid (`4`).
    Grid,
}

impl PaneMode {
    /// Ordered list of all workspace pane modes for toolbar controls.
    pub const ALL: [Self; 3] = [Self::Single, Self::Split, Self::Grid];

    /// Number of visible terminal panes in this mode.
    pub const fn pane_count(self) -> usize {
        match self {
            Self::Single => 1,
            Self::Split => 2,
            Self::Grid => 4,
        }
    }

    /// Short human-readable toolbar label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::Split => "Split",
            Self::Grid => "Grid 2x2",
        }
    }

    /// Cycles to the next pane mode (`Single` -> `Split` -> `Grid` -> `Single`).
    pub const fn next(self) -> Self {
        match self {
            Self::Single => Self::Split,
            Self::Split => Self::Grid,
            Self::Grid => Self::Single,
        }
    }
}

/// Persistent workspace layout persisted as JSON (`~/.config/wells/layout.json`).
///
/// Backwards-compatible with F13 `layout.json` files (`split: true` or `split_enabled: true`
/// automatically bridges to [`PaneMode::Split`], and 2-element `pane_sessions` arrays pad to 4).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkspaceLayout {
    /// Legacy F13 split indicator kept synchronized with `pane_mode != PaneMode::Single`.
    pub split: bool,
    /// Active multi-pane mode (`single`, `split`, or `grid`).
    pub pane_mode: PaneMode,
    /// Currently focused pane index (`0..visible_pane_count()`).
    pub focused_pane: usize,
    /// Session ID assigned to each pane slot (`[P1, P2, P3, P4]`).
    pub pane_sessions: [Option<String>; MAX_PANES],
    /// Attention sidebar width in logical pixels.
    pub sidebar_width: f32,
    /// Active sidebar session filter.
    pub filter: SessionFilter,
    /// Active top Team Tab filter (`None` = `All`, `Some(team_id)` = specific team).
    #[serde(default)]
    pub active_team_tab: Option<String>,
    /// Whether the right-side dockable Agent Inspector panel is open.
    #[serde(default)]
    pub inspector_open: bool,
    /// Fields this version does not interpret. They round-trip through `layout.json`.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Alias kept for clarity in documentation and tests referencing `LayoutConfig`.
pub type LayoutConfig = WorkspaceLayout;

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self {
            split: false,
            pane_mode: PaneMode::Single,
            focused_pane: 0,
            pane_sessions: std::array::from_fn(|_| None),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
            active_team_tab: None,
            inspector_open: false,
            extra: Map::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RawWorkspaceLayout {
    split: Option<bool>,
    split_enabled: Option<bool>,
    pane_mode: Option<PaneMode>,
    focused_pane: usize,
    #[serde(deserialize_with = "deserialize_pane_sessions")]
    pane_sessions: [Option<String>; MAX_PANES],
    sidebar_width: f32,
    filter: SessionFilter,
    active_team_tab: Option<String>,
    inspector_open: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for RawWorkspaceLayout {
    fn default() -> Self {
        Self {
            split: None,
            split_enabled: None,
            pane_mode: None,
            focused_pane: 0,
            pane_sessions: std::array::from_fn(|_| None),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
            active_team_tab: None,
            inspector_open: false,
            extra: Map::new(),
        }
    }
}

fn deserialize_pane_sessions<'de, D>(
    deserializer: D,
) -> Result<[Option<String>; MAX_PANES], D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<Option<String>>::deserialize(deserializer)?;
    let mut slots: [Option<String>; MAX_PANES] = std::array::from_fn(|_| None);
    for (dst, src) in slots.iter_mut().zip(raw) {
        *dst = src.filter(|s| !s.trim().is_empty());
    }
    Ok(slots)
}

impl<'de> Deserialize<'de> for WorkspaceLayout {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawWorkspaceLayout::deserialize(deserializer)?;
        let legacy_split = raw.split.or(raw.split_enabled).unwrap_or(false);
        let pane_mode = match raw.pane_mode {
            Some(mode) => mode,
            None if legacy_split => PaneMode::Split,
            None => PaneMode::Single,
        };
        let mut layout = Self {
            split: pane_mode != PaneMode::Single,
            pane_mode,
            focused_pane: raw.focused_pane,
            pane_sessions: raw.pane_sessions,
            sidebar_width: raw.sidebar_width,
            filter: raw.filter,
            active_team_tab: raw.active_team_tab,
            inspector_open: raw.inspector_open,
            extra: raw.extra,
        };
        layout.normalize();
        Ok(layout)
    }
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

impl WorkspaceLayout {
    /// Clamps invariants after deserialization or mutation.
    pub fn normalize(&mut self) {
        if !self.sidebar_width.is_finite() {
            self.sidebar_width = DEFAULT_SIDEBAR_WIDTH;
        } else {
            self.sidebar_width = self
                .sidebar_width
                .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        }

        // Preserve backwards compatibility if a caller sets `split = true` directly while
        // leaving `pane_mode` at its default `Single`.
        if self.split && self.pane_mode == PaneMode::Single {
            self.pane_mode = PaneMode::Split;
        } else {
            self.split = self.pane_mode != PaneMode::Single;
        }

        let max_index = self.visible_pane_count().saturating_sub(1);
        if self.focused_pane > max_index {
            self.focused_pane = max_index;
        }

        self.active_team_tab = self
            .active_team_tab
            .take()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());

        for key in [
            "split",
            "split_enabled",
            "pane_mode",
            "focused_pane",
            "pane_sessions",
            "sidebar_width",
            "filter",
            "active_team_tab",
            "inspector_open",
        ] {
            self.extra.remove(key);
        }
    }

    /// Switches to `mode`, preserving the focused pane's session when shrinking visible panes.
    pub fn set_pane_mode(&mut self, mode: PaneMode) {
        let new_count = mode.pane_count();
        if self.focused_pane >= new_count
            && let Some(focused_session) = self.pane_sessions[self.focused_pane].clone()
        {
            let target_slot = new_count.saturating_sub(1);
            self.pane_sessions[target_slot] = Some(focused_session);
        }
        self.pane_mode = mode;
        self.split = mode != PaneMode::Single;
        self.normalize();
    }

    /// Enables side-by-side 2-pane split mode.
    pub fn split(&mut self) {
        self.set_pane_mode(PaneMode::Split);
    }

    /// Enables 2x2 4-pane grid mode.
    pub fn grid(&mut self) {
        self.set_pane_mode(PaneMode::Grid);
    }

    /// Collapses back to single-pane mode, preserving the focused pane's session when available.
    pub fn unsplit(&mut self) {
        self.set_pane_mode(PaneMode::Single);
    }

    /// Toggles between single-pane and 2-pane split mode (or collapses from grid to single).
    pub fn toggle_split(&mut self) {
        if self.pane_mode == PaneMode::Single {
            self.split();
        } else {
            self.unsplit();
        }
    }

    /// Cycles pane mode (`Single` -> `Split` -> `Grid` -> `Single`).
    pub fn cycle_pane_mode(&mut self) {
        self.set_pane_mode(self.pane_mode.next());
    }

    /// Moves keyboard/selection focus to pane `idx`, clamped to the active pane count.
    pub fn focus_pane(&mut self, idx: usize) {
        let max_idx = self.visible_pane_count().saturating_sub(1);
        self.focused_pane = idx.min(max_idx);
    }

    /// Assigns `session_id` to the currently focused pane.
    pub fn assign_session(&mut self, session_id: impl Into<String>) {
        self.normalize();
        self.pane_sessions[self.focused_pane] = Some(session_id.into());
    }

    /// Assigns `session_id` to an explicit pane index (`0..MAX_PANES`).
    pub fn assign_session_to_pane(&mut self, pane: usize, session_id: impl Into<String>) {
        let idx = pane.min(MAX_PANES - 1);
        self.pane_sessions[idx] = Some(session_id.into());
    }

    /// Clears `session_id` from any pane bound to it, returning the cleared pane indices.
    pub fn remove_session(&mut self, session_id: &str) -> Vec<usize> {
        let mut cleared = Vec::new();
        for (idx, slot) in self.pane_sessions.iter_mut().enumerate() {
            if slot.as_deref() == Some(session_id) {
                *slot = None;
                cleared.push(idx);
            }
        }
        cleared
    }

    /// Returns the session ID assigned to the currently focused pane, if any.
    pub fn active_session_id(&self) -> Option<&str> {
        let idx = self
            .focused_pane
            .min(self.visible_pane_count().saturating_sub(1));
        self.pane_sessions[idx].as_deref()
    }

    /// Returns the number of visible panes (`1`, `2`, or `4`).
    pub const fn visible_pane_count(&self) -> usize {
        self.pane_mode.pane_count()
    }

    /// Sets the active top Team Tab (`None` = `All`).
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
    fn split_focus_assign_and_unsplit_behavior() {
        let mut layout = WorkspaceLayout::default();
        assert!(!layout.split);
        assert_eq!(layout.pane_mode, PaneMode::Single);
        assert_eq!(layout.focused_pane, 0);
        assert_eq!(layout.visible_pane_count(), 1);

        layout.assign_session("s-alpha");
        assert_eq!(layout.active_session_id(), Some("s-alpha"));

        // Focusing pane 1 while unsplit stays on pane 0.
        layout.focus_pane(1);
        assert_eq!(layout.focused_pane, 0);

        // Split enables pane 1.
        layout.split();
        assert!(layout.split);
        assert_eq!(layout.pane_mode, PaneMode::Split);
        assert_eq!(layout.visible_pane_count(), 2);

        layout.focus_pane(1);
        assert_eq!(layout.focused_pane, 1);
        layout.assign_session("s-beta");
        assert_eq!(layout.pane_sessions[0].as_deref(), Some("s-alpha"));
        assert_eq!(layout.pane_sessions[1].as_deref(), Some("s-beta"));
        assert_eq!(layout.active_session_id(), Some("s-beta"));

        // Unsplitting while focused on pane 1 promotes pane 1's session into pane 0.
        layout.unsplit();
        assert!(!layout.split);
        assert_eq!(layout.pane_mode, PaneMode::Single);
        assert_eq!(layout.focused_pane, 0);
        assert_eq!(layout.active_session_id(), Some("s-beta"));
    }

    #[test]
    fn grid_mode_supports_four_panes_focus_assign_and_shrink_promotion() {
        let mut layout = WorkspaceLayout::default();
        layout.grid();
        assert!(layout.split);
        assert_eq!(layout.pane_mode, PaneMode::Grid);
        assert_eq!(layout.visible_pane_count(), 4);

        for idx in 0..4 {
            layout.focus_pane(idx);
            assert_eq!(layout.focused_pane, idx);
            layout.assign_session(format!("s-{idx}"));
        }
        assert_eq!(layout.active_session_id(), Some("s-3"));

        // Focusing beyond 3 clamps to 3.
        layout.focus_pane(9);
        assert_eq!(layout.focused_pane, 3);

        // Shrinking Grid -> Split while focused on pane 3 promotes s-3 into pane 1.
        layout.set_pane_mode(PaneMode::Split);
        assert_eq!(layout.visible_pane_count(), 2);
        assert_eq!(layout.focused_pane, 1);
        assert_eq!(layout.active_session_id(), Some("s-3"));
        assert_eq!(layout.pane_sessions[0].as_deref(), Some("s-0"));

        // Cycling modes visits Single -> Split -> Grid -> Single.
        layout.unsplit();
        assert_eq!(layout.pane_mode, PaneMode::Single);
        layout.cycle_pane_mode();
        assert_eq!(layout.pane_mode, PaneMode::Split);
        layout.cycle_pane_mode();
        assert_eq!(layout.pane_mode, PaneMode::Grid);
        layout.cycle_pane_mode();
        assert_eq!(layout.pane_mode, PaneMode::Single);
    }

    #[test]
    fn remove_session_clears_matching_panes_only() {
        let mut layout = WorkspaceLayout::default();
        layout.grid();
        layout.assign_session_to_pane(0, "s-1");
        layout.assign_session_to_pane(1, "s-2");
        layout.assign_session_to_pane(2, "s-3");
        layout.assign_session_to_pane(3, "s-1");

        assert_eq!(layout.remove_session("s-missing"), Vec::<usize>::new());
        assert_eq!(layout.remove_session("s-2"), vec![1]);
        assert_eq!(layout.pane_sessions[0].as_deref(), Some("s-1"));
        assert_eq!(layout.pane_sessions[1], None);
        assert_eq!(layout.pane_sessions[2].as_deref(), Some("s-3"));

        // Same session in multiple panes gets cleared from all of them.
        assert_eq!(layout.remove_session("s-1"), vec![0, 3]);
        assert_eq!(layout.pane_sessions, [None, None, Some("s-3".into()), None]);
    }

    #[test]
    fn json_round_trip_v2_and_atomic_save_load() {
        let dir = unique_temp_dir("roundtrip-v2");
        let path = dir.join("nested").join("layout.json");

        let mut layout = WorkspaceLayout {
            split: true,
            pane_mode: PaneMode::Grid,
            focused_pane: 3,
            pane_sessions: [
                Some("s-one".into()),
                Some("s-two".into()),
                Some("s-three".into()),
                Some("s-four".into()),
            ],
            sidebar_width: 310.0,
            filter: SessionFilter::Attention,
            active_team_tab: Some("team-alpha".into()),
            inspector_open: true,
            extra: Map::new(),
        };
        layout.save_to_path(&path).expect("atomic save");
        assert!(path.exists());

        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);
        assert_eq!(loaded.layout, layout);

        // Out-of-range values normalize cleanly on load.
        layout.sidebar_width = 9999.0;
        layout.focused_pane = 99;
        layout.save_to_path(&path).expect("save normalized");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert_eq!(loaded.layout.sidebar_width, MAX_SIDEBAR_WIDTH);
        assert_eq!(loaded.layout.focused_pane, 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn f13_layout_backwards_compatibility_bridges_split_and_split_enabled() {
        let dir = unique_temp_dir("f13-compat");
        let path = dir.join("layout.json");

        // F13 layout file using `"split": true` and 2-element `pane_sessions`.
        let f13_raw = r#"{
            "split": true,
            "focused_pane": 1,
            "pane_sessions": ["s-left", "s-right"],
            "sidebar_width": 290.0,
            "filter": "running"
        }"#;
        fs::write(&path, f13_raw).expect("write f13 layout");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);
        assert!(loaded.layout.split);
        assert_eq!(loaded.layout.pane_mode, PaneMode::Split);
        assert_eq!(loaded.layout.focused_pane, 1);
        assert_eq!(loaded.layout.pane_sessions[0].as_deref(), Some("s-left"));
        assert_eq!(loaded.layout.pane_sessions[1].as_deref(), Some("s-right"));
        assert_eq!(loaded.layout.pane_sessions[2], None);
        assert_eq!(loaded.layout.pane_sessions[3], None);
        assert_eq!(loaded.layout.active_team_tab, None);
        assert!(!loaded.layout.inspector_open);

        // Variant using `"split_enabled": true` also bridges to PaneMode::Split.
        let legacy_split_enabled = r#"{"split_enabled": true, "pane_sessions": ["s-1"]}"#;
        fs::write(&path, legacy_split_enabled).expect("write split_enabled layout");
        let loaded2 = WorkspaceLayout::load_from_path(&path);
        assert!(loaded2.persist);
        assert_eq!(loaded2.layout.pane_mode, PaneMode::Split);
        assert!(loaded2.layout.split);
        assert_eq!(loaded2.layout.pane_sessions[0].as_deref(), Some("s-1"));
        assert!(loaded2.layout.extra.get("split_enabled").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_from_path_falls_back_gracefully_on_missing_or_corrupt_json() {
        let dir = unique_temp_dir("corrupt");
        let missing = dir.join("does-not-exist.json");
        let missing_loaded = WorkspaceLayout::load_from_path(&missing);
        assert!(missing_loaded.persist);
        assert_eq!(missing_loaded.layout, WorkspaceLayout::default());

        let corrupt = dir.join("corrupt.json");
        let original = b"{ not valid json !!!";
        fs::write(&corrupt, original).expect("write corrupt file");
        let corrupt_loaded = WorkspaceLayout::load_from_path(&corrupt);
        assert!(!corrupt_loaded.persist);
        assert_eq!(corrupt_loaded.layout, WorkspaceLayout::default());
        assert_eq!(fs::read(&corrupt).expect("reread"), original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_layout_fields_round_trip() {
        let dir = unique_temp_dir("unknown");
        let path = dir.join("layout.json");
        let raw = r#"{"split":true,"focused_pane":0,"pane_sessions":["s-a",null],"sidebar_width":270.0,"filter":"all","theme":"midnight","future":{"n":1}}"#;
        fs::write(&path, raw).expect("write");

        let loaded = WorkspaceLayout::load_from_path(&path);
        assert!(loaded.persist);
        assert_eq!(loaded.layout.pane_mode, PaneMode::Split);
        assert_eq!(loaded.layout.pane_sessions[0].as_deref(), Some("s-a"));
        assert_eq!(
            loaded.layout.extra.get("theme").and_then(Value::as_str),
            Some("midnight")
        );
        assert!(loaded.layout.extra.get("split").is_none());

        loaded.layout.save_to_path(&path).expect("save");
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("saved json");
        assert_eq!(saved["theme"], "midnight");
        assert_eq!(saved["future"]["n"], 1);
        assert_eq!(saved["pane_sessions"][0], "s-a");
        assert_eq!(saved["pane_mode"], "split");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_filter_and_pane_mode_labels_cover_all_variants() {
        let labels: Vec<&str> = SessionFilter::ALL.iter().map(|f| f.label()).collect();
        assert_eq!(labels, vec!["All", "Attention", "Running", "Exited"]);
        let mode_labels: Vec<&str> = PaneMode::ALL.iter().map(|m| m.label()).collect();
        assert_eq!(mode_labels, vec!["Single", "Split", "Grid 2x2"]);
    }
}

//! Serializable workspace layout model (`~/.config/wells/layout.json`) for `wells-app`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default sidebar width in logical pixels.
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 270.0;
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

/// Persistent workspace layout persisted as JSON (`~/.config/wells/layout.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceLayout {
    /// Whether the main terminal workspace is split into 2 side-by-side panes.
    pub split: bool,
    /// Currently focused pane index (`0` or `1`; always `0` when `!split`).
    pub focused_pane: usize,
    /// Session ID assigned to each pane slot (`[left/primary, right/secondary]`).
    pub pane_sessions: [Option<String>; 2],
    /// Attention sidebar width in logical pixels.
    pub sidebar_width: f32,
    /// Active sidebar session filter.
    pub filter: SessionFilter,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self {
            split: false,
            focused_pane: 0,
            pane_sessions: [None, None],
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            filter: SessionFilter::All,
        }
    }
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

        if self.split {
            if self.focused_pane > 1 {
                self.focused_pane = 1;
            }
        } else {
            self.focused_pane = 0;
        }
    }

    /// Enables side-by-side 2-pane split mode.
    pub fn split(&mut self) {
        self.split = true;
        self.normalize();
    }

    /// Collapses back to single-pane mode, preserving the focused pane's session when available.
    pub fn unsplit(&mut self) {
        if self.split && self.focused_pane == 1 && self.pane_sessions[1].is_some() {
            self.pane_sessions[0] = self.pane_sessions[1].clone();
        }
        self.split = false;
        self.focused_pane = 0;
    }

    /// Toggles between single-pane and 2-pane split mode.
    pub fn toggle_split(&mut self) {
        if self.split {
            self.unsplit();
        } else {
            self.split();
        }
    }

    /// Moves keyboard/selection focus to pane `idx` (`0` or `1` when split, otherwise `0`).
    pub fn focus_pane(&mut self, idx: usize) {
        if self.split {
            self.focused_pane = idx.min(1);
        } else {
            self.focused_pane = 0;
        }
    }

    /// Assigns `session_id` to the currently focused pane.
    pub fn assign_session(&mut self, session_id: impl Into<String>) {
        self.normalize();
        self.pane_sessions[self.focused_pane] = Some(session_id.into());
    }

    /// Assigns `session_id` to an explicit pane index (`0` or `1`).
    pub fn assign_session_to_pane(&mut self, pane: usize, session_id: impl Into<String>) {
        let idx = pane.min(1);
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
        let idx = if self.split {
            self.focused_pane.min(1)
        } else {
            0
        };
        self.pane_sessions[idx].as_deref()
    }

    /// Returns the number of visible panes (`1` or `2`).
    pub const fn visible_pane_count(&self) -> usize {
        if self.split { 2 } else { 1 }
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

    /// Loads a [`WorkspaceLayout`] from `path`, gracefully falling back to [`Self::default`]
    /// if the file is missing, unreadable, or contains invalid JSON.
    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(mut layout) => {
                layout.normalize();
                layout
            }
            Err(_) => Self::default(),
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
        assert_eq!(layout.focused_pane, 0);
        assert_eq!(layout.active_session_id(), Some("s-beta"));
    }

    #[test]
    fn remove_session_clears_matching_panes_only() {
        let mut layout = WorkspaceLayout::default();
        layout.split();
        layout.assign_session_to_pane(0, "s-1");
        layout.assign_session_to_pane(1, "s-2");

        assert_eq!(layout.remove_session("s-missing"), Vec::<usize>::new());
        assert_eq!(layout.remove_session("s-2"), vec![1]);
        assert_eq!(layout.pane_sessions[0].as_deref(), Some("s-1"));
        assert_eq!(layout.pane_sessions[1], None);

        // Same session in both panes gets cleared from both.
        layout.assign_session_to_pane(1, "s-1");
        assert_eq!(layout.remove_session("s-1"), vec![0, 1]);
        assert_eq!(layout.pane_sessions, [None, None]);
    }

    #[test]
    fn json_round_trip_and_atomic_save_load() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("nested").join("layout.json");

        let mut layout = WorkspaceLayout {
            split: true,
            focused_pane: 1,
            pane_sessions: [Some("s-one".into()), Some("s-two".into())],
            sidebar_width: 310.0,
            filter: SessionFilter::Attention,
        };
        layout.save_to_path(&path).expect("atomic save");
        assert!(path.exists());

        let loaded = WorkspaceLayout::load_from_path(&path);
        assert_eq!(loaded, layout);

        // Out-of-range values normalize cleanly on load.
        layout.sidebar_width = 9999.0;
        layout.focused_pane = 99;
        layout.save_to_path(&path).expect("save normalized");
        let loaded = WorkspaceLayout::load_from_path(&path);
        assert_eq!(loaded.sidebar_width, MAX_SIDEBAR_WIDTH);
        assert_eq!(loaded.focused_pane, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_from_path_falls_back_gracefully_on_missing_or_corrupt_json() {
        let dir = unique_temp_dir("corrupt");
        let missing = dir.join("does-not-exist.json");
        assert_eq!(
            WorkspaceLayout::load_from_path(&missing),
            WorkspaceLayout::default()
        );

        let corrupt = dir.join("corrupt.json");
        fs::write(&corrupt, "{ not valid json !!!").expect("write corrupt file");
        assert_eq!(
            WorkspaceLayout::load_from_path(&corrupt),
            WorkspaceLayout::default()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_filter_labels_cover_all_variants() {
        let labels: Vec<&str> = SessionFilter::ALL.iter().map(|f| f.label()).collect();
        assert_eq!(labels, vec!["All", "Attention", "Running", "Exited"]);
    }
}

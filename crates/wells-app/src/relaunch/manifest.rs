use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wells_protocol::{AgentKind, SessionInfo};

use crate::layout::WorkspaceLayout;
use crate::preferences::AppPreferences;
use crate::state::AppState;
use crate::tool_tab::ToolKind;

pub const RESTORE_FORMAT: u32 = 1;
const DIR: &str = "relaunch";
const FILE: &str = "restore.json";
const INCOMPLETE_FILE: &str = "restore.incomplete.json";
const INVALID_FILE: &str = "restore.invalid.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreManifest {
    pub format: u32,
    pub from_version: String,
    pub created_at_ms: u64,
    pub layout: WorkspaceLayout,
    #[serde(default)]
    pub attached: BTreeMap<u64, String>,
    #[serde(default)]
    pub running: BTreeMap<String, String>,
    #[serde(default)]
    pub drafts: Drafts,
    #[serde(default)]
    pub ui: UiSnapshot,
    #[serde(default)]
    pub window: Option<WindowSnapshot>,
    #[serde(default)]
    pub not_restorable: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drafts {
    pub quick_reply: String,
    pub banner_reply: String,
    pub new_session: Option<NewSessionSnapshot>,
    pub history_query: String,
    pub launcher: Option<LauncherSnapshot>,
    pub preferences: Option<AppPreferences>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewSessionSnapshot {
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherSnapshot {
    pub folder: String,
    pub team_name: String,
    pub name: String,
    pub command: String,
    pub agent: Option<AgentKind>,
    pub destination: LauncherDestination,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherDestination {
    Select,
    Standalone,
    #[default]
    NewTeam,
    Existing(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSnapshot {
    pub surface: SurfaceSnapshot,
    pub settings: Option<String>,
    pub tool_popup: Option<ToolKind>,
    pub tool_team: Option<String>,
    pub overlays: BTreeSet<Overlay>,
    pub folded_teams: BTreeSet<String>,
    pub scroll: BTreeMap<u64, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceSnapshot {
    #[default]
    Terminal,
    Dashboard(String),
    Workflow(String),
    Git(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlay {
    Palette,
    Skill,
    AgentsPanel,
    InspectorTimeline,
}

impl Overlay {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Palette => "Command palette",
            Self::Skill => "Skill guide",
            Self::AgentsPanel => "Agents panel",
            Self::InspectorTimeline => "Inspector timeline",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub mode: WindowMode,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl WindowSnapshot {
    #[must_use]
    pub fn close_to(&self, other: &Self) -> bool {
        const SLACK: f32 = 4.0;
        self.mode == other.mode
            && (self.x - other.x).abs() <= SLACK
            && (self.y - other.y).abs() <= SLACK
            && (self.width - other.width).abs() <= SLACK
            && (self.height - other.height).abs() <= SLACK
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewParts {
    pub ui: UiSnapshot,
    pub launcher: Option<LauncherSnapshot>,
    pub preferences: Option<AppPreferences>,
    pub window: Option<WindowSnapshot>,
    pub not_restorable: Vec<String>,
}

#[must_use]
pub fn session_label(session: &SessionInfo) -> String {
    session
        .name
        .clone()
        .or_else(|| session.address.clone())
        .unwrap_or_else(|| session.id.as_str().to_owned())
}

impl Drafts {
    #[must_use]
    pub fn from_state(state: &AppState) -> Self {
        let new_session = state.new_session.open.then(|| NewSessionSnapshot {
            name: state.new_session.name.clone(),
            command: state.new_session.command.clone(),
        });
        Self {
            quick_reply: state.quick_reply.clone(),
            banner_reply: state.banner_reply_draft.clone(),
            new_session,
            history_query: state.history.query.clone(),
            launcher: None,
            preferences: None,
        }
    }

    #[must_use]
    pub fn unsent(&self) -> Vec<&'static str> {
        let launcher_text = self
            .launcher
            .as_ref()
            .is_some_and(|l| !l.name.trim().is_empty() || !l.command.trim().is_empty());
        let new_session_text = self
            .new_session
            .as_ref()
            .is_some_and(|n| !n.name.trim().is_empty() || !n.command.trim().is_empty());
        [
            (!self.quick_reply.trim().is_empty(), "Quick Reply"),
            (!self.banner_reply.trim().is_empty(), "Needs You reply"),
            (new_session_text, "New Session"),
            (launcher_text, "Launcher"),
            (self.preferences.is_some(), "Appearance settings"),
        ]
        .into_iter()
        .filter_map(|(present, label)| present.then_some(label))
        .collect()
    }

    pub fn apply_to_state(&self, state: &mut AppState) {
        state.quick_reply.clone_from(&self.quick_reply);
        state.banner_reply_draft.clone_from(&self.banner_reply);
        state.history.query.clone_from(&self.history_query);
        if let Some(draft) = &self.new_session {
            state.new_session.open = true;
            state.new_session.name.clone_from(&draft.name);
            state.new_session.command.clone_from(&draft.command);
        }
    }
}

impl RestoreManifest {
    #[must_use]
    pub fn capture(state: &AppState, parts: ViewParts, created_at_ms: u64) -> Self {
        let mut drafts = Drafts::from_state(state);
        drafts.launcher = parts.launcher;
        drafts.preferences = parts.preferences;
        let mut layout = state.layout.clone();
        layout.normalize();
        Self {
            format: RESTORE_FORMAT,
            from_version: wells_core::BINARY_VERSION.to_owned(),
            created_at_ms,
            layout,
            attached: state
                .live_panes
                .iter()
                .map(|(pane, session)| (pane.0, session.clone()))
                .collect(),
            running: state
                .sessions
                .iter()
                .filter(|s| !s.process.is_exited())
                .map(|s| (s.id.as_str().to_owned(), session_label(s)))
                .collect(),
            drafts,
            ui: parts.ui,
            window: parts.window,
            not_restorable: parts.not_restorable,
        }
    }

    pub fn apply_to_state(&self, state: &mut AppState) {
        let id_tag = state.layout.id_tag;
        state.layout = self.layout.clone();
        state.layout.id_tag = id_tag;
        state.layout.normalize();
        self.drafts.apply_to_state(state);
    }

    #[must_use]
    pub fn label_for(&self, session_id: &str) -> String {
        self.running
            .get(session_id)
            .cloned()
            .unwrap_or_else(|| session_id.to_owned())
    }
}

#[must_use]
pub fn manifest_path(state_dir: &Path) -> PathBuf {
    state_dir.join(DIR).join(FILE)
}

#[must_use]
pub fn incomplete_manifest_path(state_dir: &Path) -> PathBuf {
    state_dir.join(DIR).join(INCOMPLETE_FILE)
}

pub fn write_manifest(state_dir: &Path, manifest: &RestoreManifest) -> Result<PathBuf, String> {
    let path = manifest_path(state_dir);
    let dir = state_dir.join(DIR);
    fs::create_dir_all(&dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    let json = serde_json::to_string_pretty(manifest)
        .map_err(|err| format!("cannot encode the restore manifest: {err}"))?;
    let tmp = dir.join(format!(".{FILE}.tmp.{}", std::process::id()));
    fs::write(&tmp, format!("{json}\n"))
        .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {}: {err}", path.display())
    })?;
    Ok(path)
}

pub fn load_manifest(state_dir: &Path) -> Result<Option<RestoreManifest>, String> {
    let path = manifest_path(state_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    match serde_json::from_str::<RestoreManifest>(&raw) {
        Ok(manifest) if manifest.format == RESTORE_FORMAT => Ok(Some(manifest)),
        Ok(manifest) => Err(set_aside(
            state_dir,
            &format!("unsupported restore format {}", manifest.format),
        )),
        Err(err) => Err(set_aside(state_dir, &err.to_string())),
    }
}

fn set_aside(state_dir: &Path, reason: &str) -> String {
    let target = state_dir.join(DIR).join(INVALID_FILE);
    match fs::rename(manifest_path(state_dir), &target) {
        Ok(()) => format!(
            "Could not restore the previous session ({reason}); kept it at {}",
            target.display()
        ),
        Err(err) => format!("Could not restore the previous session ({reason}; {err})"),
    }
}

pub fn finish_manifest(state_dir: &Path, complete: bool) -> Result<(), String> {
    let path = manifest_path(state_dir);
    let result = if complete {
        fs::remove_file(&path)
    } else {
        fs::rename(&path, incomplete_manifest_path(state_dir))
    };
    match result {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot finish {}: {err}", path.display())),
    }
}

pub fn discard_manifest(state_dir: &Path) {
    let _ = fs::remove_file(manifest_path(state_dir));
}

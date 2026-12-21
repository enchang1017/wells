use super::model::DockSlot;

pub const PANEL_TEAMS: &str = "teams";
pub const PANEL_INSPECTOR: &str = "inspector";
pub const PANEL_QUICK_REPLY: &str = "quick_reply";
pub const PANEL_SPACES: &str = "spaces";
pub const PANEL_AGENTS: &str = "agents";
pub const PANEL_GIT: &str = "git";
pub const PANEL_OUTPUT: &str = "output";
pub const PANEL_INBOX: &str = "inbox";
pub const PANEL_DEVTOOLS: &str = "devtools";
pub const PANEL_RADAR: &str = "radar";

pub const BUILTIN_PANEL_IDS: [&str; 10] = [
    PANEL_TEAMS,
    PANEL_INSPECTOR,
    PANEL_QUICK_REPLY,
    PANEL_SPACES,
    PANEL_AGENTS,
    PANEL_GIT,
    PANEL_OUTPUT,
    PANEL_INBOX,
    PANEL_DEVTOOLS,
    PANEL_RADAR,
];

const MAX_PANEL_ID_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelSpec {
    pub id: String,
    pub title: String,
    pub docks: Vec<DockSlot>,
}

impl PanelSpec {
    #[must_use]
    pub fn new(id: &str, title: &str, docks: &[DockSlot]) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            docks: docks.to_vec(),
        }
    }

    #[must_use]
    pub fn default_dock(&self) -> DockSlot {
        self.docks.first().copied().unwrap_or(DockSlot::Left)
    }

    #[must_use]
    pub fn allows(&self, slot: DockSlot) -> bool {
        self.docks.contains(&slot)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelRegistry {
    specs: Vec<PanelSpec>,
}

impl Default for PanelRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl PanelRegistry {
    #[must_use]
    pub fn with_builtins() -> Self {
        Self {
            specs: vec![
                PanelSpec::new(PANEL_TEAMS, "Teams", &[DockSlot::Left]),
                PanelSpec::new(PANEL_INSPECTOR, "Agent Inspector", &[DockSlot::Right]),
                PanelSpec::new(PANEL_QUICK_REPLY, "Quick Reply", &[DockSlot::Bottom]),
                PanelSpec::new(PANEL_SPACES, "Spaces", &[DockSlot::Left, DockSlot::Right]),
                PanelSpec::new(PANEL_AGENTS, "Agents", &[DockSlot::Left, DockSlot::Right]),
                PanelSpec::new(
                    PANEL_GIT,
                    "Git Changes",
                    &[DockSlot::Right, DockSlot::Left, DockSlot::Bottom],
                ),
                PanelSpec::new(
                    PANEL_OUTPUT,
                    "Output",
                    &[DockSlot::Bottom, DockSlot::Right, DockSlot::Left],
                ),
                PanelSpec::new(
                    PANEL_INBOX,
                    "Notifications",
                    &[DockSlot::Right, DockSlot::Left, DockSlot::Bottom],
                ),
                PanelSpec::new(
                    PANEL_DEVTOOLS,
                    "Dev Tools",
                    &[DockSlot::Right, DockSlot::Bottom, DockSlot::Left],
                ),
                PanelSpec::new(PANEL_RADAR, "Radar", &[DockSlot::Right, DockSlot::Left]),
            ],
        }
    }

    pub fn register(&mut self, spec: PanelSpec) -> Result<(), String> {
        validate_panel_id(&spec.id)?;
        if spec.docks.is_empty() {
            return Err(format!("panel `{}` must allow at least one dock", spec.id));
        }
        if self.get(&spec.id).is_some() {
            return Err(format!("panel `{}` is already registered", spec.id));
        }
        self.specs.push(spec);
        Ok(())
    }

    pub fn unregister(&mut self, id: &str) -> Result<(), String> {
        if BUILTIN_PANEL_IDS.contains(&id) {
            return Err(format!("built-in panel `{id}` cannot be removed"));
        }
        let before = self.specs.len();
        self.specs.retain(|spec| spec.id != id);
        if self.specs.len() == before {
            return Err(format!("panel `{id}` is not registered"));
        }
        Ok(())
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&PanelSpec> {
        self.specs.iter().find(|spec| spec.id == id)
    }

    #[must_use]
    pub fn all(&self) -> &[PanelSpec] {
        &self.specs
    }

    #[must_use]
    pub fn known_ids(&self) -> String {
        self.specs
            .iter()
            .map(|spec| spec.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn validate_panel_id(id: &str) -> Result<(), String> {
    if id.trim().is_empty() {
        return Err("panel id must not be empty".to_owned());
    }
    if id.chars().count() > MAX_PANEL_ID_CHARS {
        return Err(format!(
            "panel id `{id}` is longer than {MAX_PANEL_ID_CHARS} characters"
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    {
        return Err(format!(
            "panel id `{id}` may only contain letters, digits, `_`, `-`, `.` or `:`"
        ));
    }
    Ok(())
}

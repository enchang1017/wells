use serde::{Deserialize, Deserializer, Serialize};

use crate::layout::WorkspaceLayout;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Git,
    Jira,
    DevTools,
    History,
    Inbox,
}

impl ToolKind {
    pub const ALL: [Self; 5] = [
        Self::Git,
        Self::Jira,
        Self::DevTools,
        Self::History,
        Self::Inbox,
    ];

    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Jira => "jira",
            Self::DevTools => "dev_tools",
            Self::History => "history",
            Self::Inbox => "inbox",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
            Self::Jira => "Jira",
            Self::DevTools => "Dev Tools",
            Self::History => "History",
            Self::Inbox => "Inbox",
        }
    }

    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Git => "⎇",
            Self::Jira => "◆",
            Self::DevTools => "⚙",
            Self::History => "↺",
            Self::Inbox => "✉",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Git => "Graph, changes and commits for the Team or Space folder",
            Self::Jira => "Search, view and start Jira issues",
            Self::DevTools => "Kubernetes, local containers, resources and logs",
            Self::History => "Search past sessions and revive teams",
            Self::Inbox => "Notifications and alerts",
        }
    }

    #[must_use]
    pub const fn keywords(self) -> &'static str {
        match self {
            Self::Git => "git graph changes commit branch repo",
            Self::Jira => "jira issues tickets",
            Self::DevTools => "dev tools devtools kubernetes kube docker logs",
            Self::History => "history sessions revive",
            Self::Inbox => "inbox notifications alerts",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let key = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match key.as_str() {
            "devtools" => Some(Self::DevTools),
            "issues" => Some(Self::Jira),
            _ => Self::ALL.into_iter().find(|kind| kind.slug() == key),
        }
    }

    #[must_use]
    pub fn matches(self, terms: &[String]) -> bool {
        let haystack = format!("{} {}", self.label(), self.keywords()).to_lowercase();
        terms.iter().all(|term| haystack.contains(term.as_str()))
    }
}

pub(crate) fn deserialize_tool<'de, D>(deserializer: D) -> Result<Option<ToolKind>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(ToolKind::parse))
}

impl WorkspaceLayout {
    #[must_use]
    pub fn tool_tab_index(&self, kind: ToolKind) -> Option<usize> {
        self.tabs().iter().position(|tab| tab.tool == Some(kind))
    }

    #[must_use]
    pub fn active_tool(&self) -> Option<ToolKind> {
        self.active_tab().tool
    }

    pub fn pin_tool(&mut self, kind: ToolKind) -> usize {
        if let Some(index) = self.tool_tab_index(kind) {
            self.select_tab(index);
            return index;
        }
        self.new_tab(None);
        self.active_tab_mut().tool = Some(kind);
        self.active_tab_index()
    }

    pub fn demote_sole_tool_tab(&mut self, index: usize) -> bool {
        let space = self.active_space_mut();
        if space.tabs.len() != 1 {
            return false;
        }
        match space.tabs.get_mut(index) {
            Some(tab) if tab.tool.is_some() => {
                tab.tool = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "tool_tab_tests.rs"]
mod tests;

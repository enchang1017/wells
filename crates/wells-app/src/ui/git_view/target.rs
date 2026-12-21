use super::super::WellsAppView;
use super::super::desktop_control::expand_home;
use super::super::space_scope::display_folder;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum TargetRule {
    Team { name: String, worktree: bool },
    Space { name: String },
    Chosen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct GitTarget {
    pub(in crate::ui) dir: String,
    pub(in crate::ui) rule: TargetRule,
}

impl GitTarget {
    pub(in crate::ui) fn describe(&self) -> String {
        let folder = display_folder(&self.dir);
        match &self.rule {
            TargetRule::Team {
                name,
                worktree: true,
            } => format!("Team {name} worktree: {folder}"),
            TargetRule::Team { name, .. } => format!("Team {name}: {folder}"),
            TargetRule::Space { name } => format!("Space folder ({name}): {folder}"),
            TargetRule::Chosen => format!("Chosen folder: {folder}"),
        }
    }
}

fn non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

impl WellsAppView {
    pub(in crate::ui) fn git_view_target(&self) -> Result<String, String> {
        self.git_view_resolve().map(|t| t.dir)
    }

    pub(in crate::ui) fn git_view_resolve(&self) -> Result<GitTarget, String> {
        let base = self.git_view_base_target()?;
        match &self.panels.workbench.folder {
            Some(pick) if pick.base == base.dir => Ok(GitTarget {
                dir: pick.dir.clone(),
                rule: TargetRule::Chosen,
            }),
            _ => Ok(base),
        }
    }

    pub(in crate::ui) fn git_view_base_target(&self) -> Result<GitTarget, String> {
        self.git_folder_target()
    }

    /// The folder every Git surface uses: the team in context (its focused member's worktree,
    /// else the team folder), else the Space folder. Session spawn and live shell folders are
    /// never used.
    pub(in crate::ui) fn git_folder_target(&self) -> Result<GitTarget, String> {
        let space = self.state.layout.active_space();
        if let Some(alias) = space.scope().alias() {
            return Err(format!(
                "{alias} is a remote Space; open its folder on that machine"
            ));
        }
        if let Some(target) = self.team_git_target() {
            return Ok(target);
        }
        let dir = non_empty(space.default_cwd.as_deref())
            .map(expand_home)
            .ok_or_else(|| "No folder: give this Space a folder or open a team".to_owned())?;
        Ok(GitTarget {
            dir,
            rule: TargetRule::Space {
                name: space.display_name(),
            },
        })
    }

    fn team_git_target(&self) -> Option<GitTarget> {
        let team = self.selected_team_id()?;
        let teams = self.sidebar_teams();
        let entry = teams.iter().find(|t| t.id == Some(team))?;
        let name = entry.name.to_owned();
        if let Some(dir) = self.team_worktree(team) {
            let rule = TargetRule::Team {
                name,
                worktree: true,
            };
            return Some(GitTarget { dir, rule });
        }
        let dir = non_empty(entry.cwd)?.to_owned();
        let rule = TargetRule::Team {
            name,
            worktree: false,
        };
        Some(GitTarget { dir, rule })
    }

    fn team_worktree(&self, team: &str) -> Option<String> {
        let id = self.state.layout.active_session_id()?;
        let session = self.state.session_by_id(id)?;
        if session.meta.team_id.as_deref() != Some(team) {
            return None;
        }
        non_empty(session.meta.worktree_path.as_deref()).map(str::to_owned)
    }
}

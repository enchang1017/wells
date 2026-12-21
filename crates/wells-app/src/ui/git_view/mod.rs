//! Full-page Git view (F66, ADR-0039; graph-first redesign F67, ADR-0040): one screen with a
//! ref sidebar, a virtualized commit graph and a detail panel, plus the toolbar, context menus,
//! conflict banner and confirm dialogs.

mod actions;
mod graph_paint;
mod input;
mod load;
mod menu_ops;
mod model;
mod modes;
mod nav;
mod ops;
mod render;
mod render_changes;
mod render_detail;
mod render_diff;
mod render_graph;
mod render_overlay;
mod render_sidebar;
mod render_toolbar;
mod render_tools;
mod render_wip;
#[cfg(feature = "gui-visual")]
mod visual;
mod widgets;

#[cfg(test)]
mod graph_view_tests;
#[cfg(test)]
mod modes_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use gpui::UniformListScrollHandle;

use super::WellsAppView;
use super::team_model::{Destination, Surface};
use crate::review::{ForgeState, LogScope, OpReport, WorkingStatus};

pub(in crate::ui) use actions::is_git_view_action;
pub(in crate::ui) use model::{
    Detail, DiffMode, DiffSelection, Drag, FolderPick, GitField, GitMode, Handle, Loaded, LogData,
    NotRepo, OpenMenu, Pending, Prompt, PromptKind, Running, SearchState, Section, Snapshot,
    SpaceRepo, Widths,
};
pub(in crate::ui) use render_tools::GIT_ICON;

const WORKBENCH_REFRESH: Duration = Duration::from_secs(10);
const JIRA_RECHECK: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(in crate::ui) struct GitWorkbench {
    pub(in crate::ui) dir: Option<String>,
    pub(in crate::ui) snapshot: Option<Result<Snapshot, String>>,
    pub(in crate::ui) loading: bool,
    pub(in crate::ui) mode: GitMode,
    pub(in crate::ui) not_repo: Option<NotRepo>,
    pub(in crate::ui) folder: Option<FolderPick>,
    loaded_at: Option<Instant>,
    generation: u64,
    pub(in crate::ui) scope: LogScope,
    pub(in crate::ui) log_limit: usize,
    pub(in crate::ui) detail: Option<Detail>,
    autoselected: bool,
    detail_generation: u64,
    pub(in crate::ui) diff: Option<DiffSelection>,
    pub(in crate::ui) diff_mode: DiffMode,
    diff_generation: u64,
    pub(in crate::ui) summary: String,
    pub(in crate::ui) description: String,
    pub(in crate::ui) amend: bool,
    pub(in crate::ui) filter: String,
    pub(in crate::ui) search: Option<SearchState>,
    pub(in crate::ui) focus: Option<GitField>,
    pub(in crate::ui) collapsed: BTreeSet<Section>,
    pub(in crate::ui) widths: Widths,
    pub(in crate::ui) drag: Option<Drag>,
    pub(in crate::ui) menu: Option<OpenMenu>,
    pub(in crate::ui) pull_menu: Option<gpui::Point<gpui::Pixels>>,
    pub(in crate::ui) prompt: Option<Prompt>,
    pub(in crate::ui) pending: Option<Pending>,
    pub(in crate::ui) preparing: Option<&'static str>,
    pub(in crate::ui) running: Option<Running>,
    pub(in crate::ui) report: Option<OpReport>,
    pub(in crate::ui) forge: Option<(String, Option<ForgeState>)>,
    pub(in crate::ui) list_scroll: UniformListScrollHandle,
    pub(in crate::ui) diff_scroll: UniformListScrollHandle,
    jira: Option<(bool, Instant)>,
}

impl GitWorkbench {
    pub(in crate::ui) fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()?.as_ref().ok()
    }

    pub(in crate::ui) fn status(&self) -> Option<&WorkingStatus> {
        self.snapshot().map(|s| &s.status)
    }

    pub(in crate::ui) fn log(&self) -> Option<&LogData> {
        self.snapshot().map(|s| s.log.as_ref())
    }

    fn force_reload(&mut self) {
        self.loaded_at = None;
    }

    pub(in crate::ui) fn message(&self) -> String {
        let summary = self.summary.trim_end();
        let body = self.description.trim();
        if body.is_empty() {
            summary.to_owned()
        } else {
            format!("{summary}\n\n{body}")
        }
    }

    pub(in crate::ui) fn selected_row(&self) -> Option<usize> {
        let log = self.log()?;
        match self.detail.as_ref()? {
            Detail::Wip => log.wip.then_some(0),
            Detail::Commit { sha, .. } => log.row_of(sha),
            _ => None,
        }
    }

    fn field_mut(&mut self, field: GitField) -> Option<&mut String> {
        match (field, &mut self.pending) {
            (GitField::Summary, _) => Some(&mut self.summary),
            (GitField::Description, _) => Some(&mut self.description),
            (GitField::Filter, _) => Some(&mut self.filter),
            (GitField::Prompt, _) => self.prompt.as_mut().map(|p| &mut p.value),
            (GitField::Search, _) => self.search.as_mut().map(|s| &mut s.query),
            (GitField::PrTitle, Some(Pending::CreatePr(draft))) => Some(&mut draft.title),
            (GitField::PrBody, Some(Pending::CreatePr(draft))) => Some(&mut draft.body),
            _ => None,
        }
    }
}

impl WellsAppView {
    pub(in crate::ui) fn git_view_team(&self) -> Option<&str> {
        match &self.surface {
            Surface::Git(team) if !team.is_empty() => Some(team),
            _ => None,
        }
    }

    pub(in crate::ui) fn git_view_open(&self) -> bool {
        matches!(self.surface, Surface::Git(_))
    }

    pub(in crate::ui) fn git_view_target(&self) -> Result<String, String> {
        let base = self.git_view_base_target()?;
        match &self.panels.workbench.folder {
            Some(pick) if pick.base == base => Ok(pick.dir.clone()),
            _ => Ok(base),
        }
    }

    /// The focused session's worktree/cwd when it belongs to the shown team, else the team's
    /// folder, else the F56 target (focused session, then the Space folder).
    pub(in crate::ui) fn git_view_base_target(&self) -> Result<String, String> {
        let fallback = self.review_target_dir();
        let Some(team) = self.git_view_team() else {
            return fallback;
        };
        if fallback.as_ref().is_err_and(|e| e.contains("remote Space")) {
            return fallback;
        }
        let focused_team = self
            .state
            .layout
            .active_session_id()
            .and_then(|id| self.state.session_by_id(id))
            .and_then(|s| s.meta.team_id.as_deref());
        if focused_team == Some(team) {
            return fallback;
        }
        let teams = self.sidebar_teams();
        let cwd = teams
            .iter()
            .find(|t| t.id == Some(team))
            .and_then(|t| t.cwd.map(str::to_owned));
        cwd.ok_or(()).or(fallback)
    }

    pub(in crate::ui) fn open_git_view(&mut self) {
        let team = self
            .selected_team_id()
            .map(str::to_owned)
            .unwrap_or_default();
        self.select_destination(&Destination::Surface(Surface::Git(team)));
        self.panels.workbench.force_reload();
    }

    pub(in crate::ui) fn toggle_git_view(&mut self) {
        if self.git_view_open() {
            self.show_terminal();
        } else {
            self.open_git_view();
        }
    }

    /// Changed files for the top-bar badge: the workbench snapshot, else the git panel.
    pub(in crate::ui) fn changed_file_count(&self) -> Option<usize> {
        if let Some(status) = self.panels.workbench.status() {
            return Some(status.total);
        }
        match &self.panels.git.state {
            Some(crate::panels::GitPanelState::Changes { changes, .. }) => Some(changes.total),
            _ => None,
        }
    }

    pub(in crate::ui) fn jira_available(&self) -> bool {
        self.panels.workbench.jira.is_some_and(|(ok, _)| ok)
    }

    pub(in crate::ui) fn refresh_jira_availability(&mut self) {
        let fresh = self
            .panels
            .workbench
            .jira
            .is_some_and(|(_, at)| at.elapsed() < JIRA_RECHECK);
        if fresh {
            return;
        }
        let ok =
            self.jira_config_site().is_some() || self.panels.review.options.find("acli").is_some();
        self.panels.workbench.jira = Some((ok, Instant::now()));
    }
}

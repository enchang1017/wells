//! Full-page Git workbench (F66, ADR-0039): state, background loads and target resolution.

mod input;
mod ops;
mod render;
mod render_changes;
mod render_diff;
mod render_lists;
mod render_tools;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::Context;

use super::WellsAppView;
use super::team_model::{Destination, Surface};
use crate::review::{
    BranchRef, CancelToken, Change, LOG_PAGE, LogPage, OpReport, PatchFile, PatchSource, PrDraft,
    PushPreview, ReviewOptions, StashEntry, WorkingStatus, graph_rows, load_branches,
    load_commit_files, load_log, load_patch, load_stashes, load_status, repo_root,
};

pub(in crate::ui) use ops::is_git_view_action;
pub(in crate::ui) use render_tools::GIT_ICON;

const WORKBENCH_REFRESH: Duration = Duration::from_secs(10);
const JIRA_RECHECK: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui) enum GitTab {
    #[default]
    Changes,
    Branches,
    History,
    Stashes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum GitField {
    Message,
    BranchName,
    StashMessage,
    PrTitle,
    PrBody,
}

impl GitField {
    const fn multiline(self) -> bool {
        matches!(self, Self::Message | Self::PrBody)
    }
}

pub(in crate::ui) struct Snapshot {
    pub(in crate::ui) root: String,
    pub(in crate::ui) status: WorkingStatus,
    pub(in crate::ui) branches: Vec<BranchRef>,
    pub(in crate::ui) stashes: Vec<StashEntry>,
    pub(in crate::ui) log: LogPage,
    pub(in crate::ui) graph: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum Pending {
    Discard(Vec<Change>),
    DeleteBranch { name: String, force: bool },
    DropStash(StashEntry),
    Push(PushPreview),
    CreatePr(PrDraft),
}

pub(in crate::ui) struct Running {
    pub(in crate::ui) label: String,
    pub(in crate::ui) cancel: CancelToken,
    pub(in crate::ui) started: Instant,
}

pub(in crate::ui) struct DiffSelection {
    pub(in crate::ui) source: PatchSource,
    pub(in crate::ui) path: String,
    pub(in crate::ui) patch: Option<Result<PatchFile, String>>,
}

pub(in crate::ui) struct CommitSelection {
    pub(in crate::ui) sha: String,
    pub(in crate::ui) files: Option<Result<Vec<Change>, String>>,
}

#[derive(Default)]
pub(in crate::ui) struct GitWorkbench {
    pub(in crate::ui) dir: Option<String>,
    pub(in crate::ui) snapshot: Option<Result<Snapshot, String>>,
    pub(in crate::ui) loading: bool,
    loaded_at: Option<Instant>,
    generation: u64,
    pub(in crate::ui) tab: GitTab,
    pub(in crate::ui) message: String,
    pub(in crate::ui) amend: bool,
    pub(in crate::ui) branch_name: String,
    pub(in crate::ui) branch_start: Option<String>,
    pub(in crate::ui) stash_message: String,
    pub(in crate::ui) focus: Option<GitField>,
    pub(in crate::ui) diff: Option<DiffSelection>,
    diff_generation: u64,
    pub(in crate::ui) commit: Option<CommitSelection>,
    pub(in crate::ui) log_limit: usize,
    pub(in crate::ui) pending: Option<Pending>,
    pub(in crate::ui) preparing: Option<&'static str>,
    pub(in crate::ui) running: Option<Running>,
    pub(in crate::ui) report: Option<OpReport>,
    jira: Option<(bool, Instant)>,
}

impl GitWorkbench {
    pub(in crate::ui) fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()?.as_ref().ok()
    }

    pub(in crate::ui) fn status(&self) -> Option<&WorkingStatus> {
        self.snapshot().map(|s| &s.status)
    }

    fn force_reload(&mut self) {
        self.loaded_at = None;
    }

    fn field_mut(&mut self, field: GitField) -> Option<&mut String> {
        match (field, &mut self.pending) {
            (GitField::Message, _) => Some(&mut self.message),
            (GitField::BranchName, _) => Some(&mut self.branch_name),
            (GitField::StashMessage, _) => Some(&mut self.stash_message),
            (GitField::PrTitle, Some(Pending::CreatePr(draft))) => Some(&mut draft.title),
            (GitField::PrBody, Some(Pending::CreatePr(draft))) => Some(&mut draft.body),
            _ => None,
        }
    }
}

fn load_snapshot(
    dir: &Path,
    log_limit: usize,
    options: &ReviewOptions,
) -> Result<Snapshot, String> {
    let root = repo_root(dir, options)?;
    let path = PathBuf::from(&root);
    let status = load_status(&path, options)?;
    let branches = load_branches(&path, options).unwrap_or_default();
    let stashes = load_stashes(&path, options).unwrap_or_default();
    let log = load_log(&path, log_limit, options).unwrap_or_default();
    let graph = graph_rows(&log.commits);
    Ok(Snapshot {
        root,
        status,
        branches,
        stashes,
        log,
        graph,
    })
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

    /// The focused session's worktree/cwd when it belongs to the shown team, else the team's
    /// folder, else the F56 target (focused session, then the Space folder).
    pub(in crate::ui) fn git_view_target(&self) -> Result<String, String> {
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

    pub(in crate::ui) fn refresh_git_workbench(&mut self, force: bool, cx: &mut Context<Self>) {
        let dir = self.git_view_target();
        let bench = &mut self.panels.workbench;
        let wanted = dir.as_ref().ok().cloned();
        let changed = bench.dir != wanted;
        let stale = bench
            .loaded_at
            .is_none_or(|at| at.elapsed() >= WORKBENCH_REFRESH);
        let busy = bench.running.is_some() || (bench.loading && !changed);
        if !(changed || force || stale) || busy {
            return;
        }
        bench.dir.clone_from(&wanted);
        bench.generation += 1;
        bench.loaded_at = Some(Instant::now());
        if changed {
            bench.diff = None;
            bench.commit = None;
            bench.pending = None;
            bench.report = None;
        }
        let dir = match dir {
            Ok(dir) => dir,
            Err(err) => {
                bench.snapshot = Some(Err(err));
                return;
            }
        };
        bench.loading = true;
        self.spawn_snapshot_load(dir, cx);
    }

    fn spawn_snapshot_load(&mut self, dir: String, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        if bench.log_limit == 0 {
            bench.log_limit = LOG_PAGE;
        }
        let (generation, limit) = (bench.generation, bench.log_limit);
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { load_snapshot(Path::new(&dir), limit, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_snapshot(generation, snapshot, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_snapshot(
        &mut self,
        generation: u64,
        snapshot: Result<Snapshot, String>,
        cx: &mut Context<Self>,
    ) {
        let bench = &mut self.panels.workbench;
        if bench.generation != generation {
            return;
        }
        bench.loading = false;
        bench.snapshot = Some(snapshot);
        let reload = bench
            .diff
            .as_ref()
            .map(|d| (d.source.clone(), d.path.clone()));
        if let Some((source, path)) = reload.filter(|(s, _)| !matches!(s, PatchSource::Commit(_))) {
            self.select_workbench_diff(source, path, cx);
        }
    }

    pub(in crate::ui) fn reload_git_workbench(&mut self, cx: &mut Context<Self>) {
        self.panels.workbench.force_reload();
        self.refresh_git_workbench(true, cx);
    }

    pub(in crate::ui) fn select_workbench_diff(
        &mut self,
        source: PatchSource,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let bench = &mut self.panels.workbench;
        let Some(root) = bench.snapshot().map(|s| s.root.clone()) else {
            return;
        };
        bench.diff_generation += 1;
        let generation = bench.diff_generation;
        let keep = bench
            .diff
            .as_ref()
            .filter(|d| d.source == source && d.path == path)
            .and_then(|d| d.patch.clone());
        bench.diff = Some(DiffSelection {
            source: source.clone(),
            path: path.clone(),
            patch: keep,
        });
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let patch = cx
                .background_executor()
                .spawn(async move { load_patch(Path::new(&root), &source, &path, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let bench = &mut view.panels.workbench;
                if bench.diff_generation == generation
                    && let Some(diff) = bench.diff.as_mut()
                {
                    diff.patch = Some(patch);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn select_workbench_commit(&mut self, sha: String, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        let Some(root) = bench.snapshot().map(|s| s.root.clone()) else {
            return;
        };
        bench.commit = Some(CommitSelection {
            sha: sha.clone(),
            files: None,
        });
        bench.diff = None;
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let lookup = sha.clone();
            let files = cx
                .background_executor()
                .spawn(async move { load_commit_files(Path::new(&root), &lookup, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(commit) = view.panels.workbench.commit.as_mut()
                    && commit.sha == sha
                {
                    commit.files = Some(files);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn load_more_log(&mut self, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        bench.log_limit = (bench.log_limit.max(LOG_PAGE) + LOG_PAGE).min(crate::review::LOG_MAX);
        self.reload_git_workbench(cx);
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

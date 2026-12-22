//! Hooks for the native Metal capture of the Git view (gui-visual only).

use gpui::{Context, Window};
use wells_core::RuntimePaths;

use super::super::WellsAppView;
use super::{Detail, DiffMode, GitMode};
use crate::backend::{AppBackend, AppBackendConfig};
use crate::review::PatchSource;

impl WellsAppView {
    /// A Midnight-themed view that never starts a daemon, for the Git view capture.
    pub fn new_for_git_visual(
        paths: RuntimePaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut config = AppBackendConfig::new(paths.clone());
        config.autostart_daemon = false;
        let backend = AppBackend::start_with_config(config);
        let mut view = Self::new_with_backend(paths, None, None, None, None, backend, window, cx);
        view.prefs_session
            .update_saved(|prefs| prefs.theme_id = crate::theme::ThemePreset::Midnight);
        view
    }

    /// Points the Git view at `dir` with an isolated git environment and opens it.
    pub fn git_visual_open(
        &mut self,
        dir: &str,
        env: Vec<(String, String)>,
        search_path: &str,
        cx: &mut Context<Self>,
    ) {
        self.panels.review.options.env.clone_from(&env);
        self.panels.review.options.search_path = search_path.to_owned();
        self.panels.git.options.env = env;
        self.git_visual_set_folder(dir, cx);
        self.open_git_view();
        self.refresh_git_workbench(true, cx);
    }

    pub fn git_visual_set_folder(&mut self, dir: &str, cx: &mut Context<Self>) {
        if let Some(space) = self.state.layout.spaces.first_mut() {
            space.default_cwd = Some(dir.to_owned());
        }
        self.reload_git_workbench(cx);
    }

    /// The snapshot is loaded, no operation runs and the shown detail and diff are ready.
    pub fn git_visual_ready(&self) -> bool {
        let bench = &self.panels.workbench;
        let detail_ready = match &bench.detail {
            Some(Detail::Commit { detail, .. }) => detail.is_some(),
            Some(Detail::Compare { files, .. } | Detail::Stash { files, .. }) => files.is_some(),
            _ => true,
        };
        let diff_ready = bench.diff.as_ref().is_none_or(|d| d.patch.is_some());
        (bench.snapshot().is_some() || bench.not_repo.is_some())
            && !bench.loading
            && bench.running.is_none()
            && detail_ready
            && diff_ready
    }

    pub fn git_visual_selected_row(&self) -> Option<usize> {
        self.panels.workbench.selected_row()
    }

    pub fn git_visual_rows(&self) -> usize {
        self.panels
            .workbench
            .log()
            .map_or(0, super::LogData::row_count)
    }

    pub fn git_visual_lanes(&self) -> usize {
        self.panels.workbench.log().map_or(0, |l| l.graph.width)
    }

    pub fn git_visual_select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.close_git_diff();
        self.select_git_row(row, cx);
    }

    /// Selects the first commit whose subject contains `text`.
    pub fn git_visual_select_subject(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let row = self.panels.workbench.log().and_then(|log| {
            let index = log.commits.iter().position(|c| c.subject.contains(text))?;
            Some(index + usize::from(log.wip))
        });
        row.inspect(|row| self.git_visual_select_row(*row, cx))
            .is_some()
    }

    pub fn git_visual_open_diff(
        &mut self,
        path: &str,
        staged: bool,
        split: bool,
        cx: &mut Context<Self>,
    ) {
        let source = if staged {
            PatchSource::Staged
        } else {
            PatchSource::Unstaged
        };
        self.panels.workbench.diff_mode = if split {
            DiffMode::Split
        } else {
            DiffMode::Unified
        };
        self.open_git_diff(source, path.to_owned(), cx);
    }

    pub fn git_visual_open_commit_diff(&mut self, split: bool, cx: &mut Context<Self>) -> bool {
        let first = match &self.panels.workbench.detail {
            Some(Detail::Commit {
                sha,
                detail: Some(Ok(detail)),
            }) => detail
                .files
                .first()
                .map(|f| (sha.clone(), f.change.path.clone())),
            _ => None,
        };
        self.panels.workbench.diff_mode = if split {
            DiffMode::Split
        } else {
            DiffMode::Unified
        };
        let Some((sha, path)) = first else {
            return false;
        };
        self.open_git_diff(PatchSource::Commit(sha), path, cx);
        true
    }

    /// Opens the hard-reset confirm for the selected commit, armed when `armed`.
    pub fn git_visual_hard_reset_dialog(&mut self, armed: bool) {
        let Some(sha) = self
            .panels
            .workbench
            .detail
            .as_ref()
            .and_then(Detail::commit_sha)
        else {
            return;
        };
        let op = crate::review::GitOp::History(crate::review::HistoryOp::Reset {
            mode: crate::review::ResetMode::Hard,
            sha: sha.to_owned(),
        });
        self.ask_git_confirm(super::Pending::Op { op, armed });
    }

    pub fn git_visual_search(&mut self, query: &str, cx: &mut Context<Self>) {
        let _ = self.run_git_search(query, cx);
    }

    pub fn git_visual_pin(&mut self, cx: &mut Context<Self>) {
        self.pin_tool_popup(cx);
    }

    pub fn git_visual_close_overlays(&mut self) {
        while self.git_escape() {}
    }

    pub fn git_visual_in_progress(&self) -> bool {
        self.panels
            .workbench
            .snapshot()
            .is_some_and(|s| s.in_progress.is_some())
    }

    pub fn git_visual_report(&self) -> Option<String> {
        self.panels
            .workbench
            .report
            .as_ref()
            .map(|r| r.message.clone())
    }

    pub fn git_visual_set_mode(&mut self, changes: bool) {
        self.set_git_mode(if changes {
            GitMode::Changes
        } else {
            GitMode::Graph
        });
    }

    pub fn git_visual_add_space(&mut self, name: &str, dir: &str) {
        let layout = &mut self.state.layout;
        let active = layout.active_space;
        layout.create_space(name, None, Some(dir.to_owned()));
        layout.select_space(active);
    }

    pub fn git_visual_not_repo(&self) -> bool {
        self.panels.workbench.not_repo.is_some()
    }
}

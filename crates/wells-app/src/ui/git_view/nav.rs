use gpui::{Context, ScrollStrategy};

use super::super::WellsAppView;
use super::{Detail, GitField, SearchState};
use crate::review::{PatchSource, search_commits, step_match};

impl WellsAppView {
    pub(in crate::ui) fn select_git_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(log) = self.panels.workbench.log() else {
            return;
        };
        if log.wip && row == 0 {
            self.select_git_wip();
        } else if let Some(sha) = log.commit_at(row).map(|c| c.sha.clone()) {
            self.select_git_commit(sha, cx);
        } else {
            return;
        }
        self.panels
            .workbench
            .list_scroll
            .scroll_to_item(row, ScrollStrategy::Nearest);
    }

    pub(in crate::ui) fn select_git_sha(
        &mut self,
        sha: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let row = self
            .panels
            .workbench
            .log()
            .and_then(|log| log.row_of(sha))
            .ok_or_else(|| {
                format!("{sha} is not in the loaded graph (load more or show all branches)")
            })?;
        self.close_git_diff();
        self.select_git_row(row, cx);
        self.panels
            .workbench
            .list_scroll
            .scroll_to_item(row, ScrollStrategy::Center);
        Ok(())
    }

    pub(in crate::ui) fn move_git_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(count) = self.panels.workbench.log().map(super::LogData::row_count) else {
            return;
        };
        if count == 0 {
            return;
        }
        let next = match self.panels.workbench.selected_row() {
            None => 0,
            Some(row) if down => (row + 1).min(count - 1),
            Some(row) => row.saturating_sub(1),
        };
        self.select_git_row(next, cx);
    }

    /// Enter: the WIP row focuses the commit summary; a commit opens its first file's diff.
    pub(in crate::ui) fn open_git_selection(&mut self, cx: &mut Context<Self>) {
        let first = match &self.panels.workbench.detail {
            Some(Detail::Wip) => {
                self.focus_git_field(GitField::Summary);
                return;
            }
            Some(Detail::Commit {
                sha,
                detail: Some(Ok(detail)),
            }) => detail
                .files
                .first()
                .map(|f| (PatchSource::Commit(sha.clone()), f.change.path.clone())),
            _ => None,
        };
        if let Some((source, path)) = first {
            self.open_git_diff(source, path, cx);
        }
    }

    /// Esc closes the innermost layer: menu, dialog, diff, search, then the selection.
    pub(in crate::ui) fn git_escape(&mut self) -> bool {
        let bench = &mut self.panels.workbench;
        if bench.menu.take().is_some() || bench.pull_menu.take().is_some() {
            return true;
        }
        if bench.prompt.is_some() {
            self.close_git_prompt();
            return true;
        }
        if bench.pending.is_some() {
            self.dismiss_git_pending();
            return true;
        }
        if bench.diff.is_some() {
            self.close_git_diff();
            return true;
        }
        if bench.search.take().is_some() {
            return true;
        }
        bench.detail.take().is_some()
    }

    pub(in crate::ui) fn open_git_search(&mut self) {
        let bench = &mut self.panels.workbench;
        if bench.search.is_none() {
            bench.search = Some(SearchState::default());
        }
        self.focus_git_field(GitField::Search);
    }

    pub(in crate::ui) fn update_git_search(&mut self, query: &str) {
        let bench = &mut self.panels.workbench;
        let found = bench
            .log()
            .map(|log| search_commits(&log.commits, query))
            .unwrap_or_default();
        if let Some(search) = bench.search.as_mut() {
            search.current = search.current.filter(|c| found.contains(c));
            search.matches = found;
        }
    }

    pub(in crate::ui) fn step_git_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        let Some(search) = bench.search.as_mut() else {
            return;
        };
        let Some(next) = step_match(&search.matches, search.current, forward) else {
            self.state.status_banner = Some("No matching commits".to_owned());
            return;
        };
        search.current = Some(next);
        let wip = bench.log().is_some_and(|l| l.wip);
        self.close_git_diff();
        self.select_git_row(next + usize::from(wip), cx);
    }

    pub(in crate::ui) fn run_git_search(
        &mut self,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if query.trim().is_empty() {
            self.panels.workbench.search = None;
            return Ok(());
        }
        self.panels.workbench.search = Some(SearchState {
            query: query.to_owned(),
            ..SearchState::default()
        });
        self.update_git_search(query);
        let empty = self
            .panels
            .workbench
            .search
            .as_ref()
            .is_none_or(|s| s.matches.is_empty());
        if empty {
            return Err(format!("no commit matches `{query}`"));
        }
        self.step_git_search(true, cx);
        Ok(())
    }
}

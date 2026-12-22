//! IDE jump, per-repository review state and the sidebar branch cache (F56, ADR-0037):
//! background branch and PR loads and the `git.*` actions.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::Context;

use super::WellsAppView;
use crate::keymap::ShortcutAction;
use crate::review::{
    BranchStatus, ForgeState, ReviewOptions, launch, load_branch_status, load_forge_state,
    plan_open_in_editor, plan_open_url,
};

const REPO_REFRESH: Duration = Duration::from_secs(30);
const BRANCH_REFRESH: Duration = Duration::from_secs(15);
const SIDEBAR_MAX_DIRS: usize = 24;

#[derive(Default)]
pub(super) struct RepoView {
    pub(super) dir: Option<String>,
    pub(super) branch: Option<Result<BranchStatus, String>>,
    pub(super) forge: Option<ForgeState>,
    pub(super) forge_loading: bool,
    loaded_at: Option<Instant>,
    generation: u64,
}

#[derive(Default)]
pub(super) struct ReviewUi {
    pub(super) options: ReviewOptions,
    pub(super) repo: RepoView,
    pub(super) branches: HashMap<String, (Option<BranchStatus>, Instant)>,
    branch_loading: bool,
}

#[cfg(test)]
pub(super) fn ui_test_options(bin: &Path) -> ReviewOptions {
    ReviewOptions {
        search_path: bin.display().to_string(),
        env: vec![
            ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ],
        ..ReviewOptions::default()
    }
}

#[must_use]
pub(super) const fn is_review_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::GitOpenInEditor | ShortcutAction::GitShowDiff | ShortcutAction::GitOpenPr
    )
}

struct RepoSnapshot {
    branch: Result<BranchStatus, String>,
}

fn load_repo(dir: &Path, options: &ReviewOptions) -> RepoSnapshot {
    RepoSnapshot {
        branch: load_branch_status(dir, options),
    }
}

impl WellsAppView {
    pub(super) fn review_target_dir(&self) -> Result<String, String> {
        self.git_folder_target().map(|target| target.dir)
    }

    pub(super) fn refresh_review(&mut self, force: bool, cx: &mut Context<Self>) {
        let dir = self.review_target_dir().ok();
        let repo = &mut self.panels.review.repo;
        let changed = repo.dir != dir;
        let stale = repo.loaded_at.is_none_or(|at| at.elapsed() >= REPO_REFRESH);
        if !(changed || force || stale) {
            return;
        }
        repo.dir.clone_from(&dir);
        repo.generation += 1;
        repo.loaded_at = Some(Instant::now());
        if changed {
            repo.branch = None;
            repo.forge = None;
        }
        let Some(dir) = dir else {
            return;
        };
        repo.forge_loading = true;
        let generation = repo.generation;
        self.spawn_repo_load(dir, generation, cx);
    }

    fn spawn_repo_load(&self, dir: String, generation: u64, cx: &mut Context<Self>) {
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let path = PathBuf::from(&dir);
            let local_options = options.clone();
            let snapshot = cx
                .background_executor()
                .spawn(async move { load_repo(&path, &local_options) })
                .await;
            let branch = snapshot.branch.clone().ok();
            let keep = this
                .update(cx, |view, cx| {
                    cx.notify();
                    view.apply_repo_snapshot(generation, snapshot)
                })
                .unwrap_or(false);
            let Some(branch) = branch.filter(|_| keep) else {
                return;
            };
            let forge = cx
                .background_executor()
                .spawn(async move { load_forge_state(Path::new(&dir), &branch, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_forge_state(generation, forge);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_repo_snapshot(&mut self, generation: u64, snapshot: RepoSnapshot) -> bool {
        let repo = &mut self.panels.review.repo;
        if repo.generation != generation {
            return false;
        }
        let ok = snapshot.branch.is_ok();
        repo.branch = Some(snapshot.branch);
        repo.forge_loading = ok;
        ok
    }

    pub(super) fn apply_forge_state(&mut self, generation: u64, state: ForgeState) {
        let repo = &mut self.panels.review.repo;
        if repo.generation == generation {
            repo.forge = Some(state);
            repo.forge_loading = false;
        }
    }

    pub(super) fn force_review_refresh(&mut self) {
        self.panels.git.force_reload();
        self.panels.review.repo.loaded_at = None;
    }

    pub(super) fn review_branch(&self) -> Option<&BranchStatus> {
        self.panels.review.repo.branch.as_ref()?.as_ref().ok()
    }
}

impl WellsAppView {
    fn sidebar_team_dirs(&self) -> Vec<String> {
        let mut dirs: Vec<String> = self
            .sidebar_teams()
            .iter()
            .filter(|team| team.id.is_some())
            .filter_map(|team| team.cwd.map(str::to_owned))
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs.truncate(SIDEBAR_MAX_DIRS);
        dirs
    }

    pub(super) fn refresh_sidebar_branches(&mut self, cx: &mut Context<Self>) {
        if self.panels.review.branch_loading {
            return;
        }
        let dirs: Vec<String> = self
            .sidebar_team_dirs()
            .into_iter()
            .filter(|dir| {
                self.panels
                    .review
                    .branches
                    .get(dir)
                    .is_none_or(|(_, at)| at.elapsed() >= BRANCH_REFRESH)
            })
            .collect();
        if dirs.is_empty() {
            return;
        }
        self.panels.review.branch_loading = true;
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    dirs.into_iter()
                        .map(|dir| {
                            let status = load_branch_status(Path::new(&dir), &options).ok();
                            (dir, status)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_sidebar_branches(loaded);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_sidebar_branches(&mut self, loaded: Vec<(String, Option<BranchStatus>)>) {
        let review = &mut self.panels.review;
        review.branch_loading = false;
        let now = Instant::now();
        for (dir, status) in loaded {
            review.branches.insert(dir, (status, now));
        }
    }

    pub(super) fn team_branch(&self, cwd: Option<&str>) -> Option<&BranchStatus> {
        self.panels.review.branches.get(cwd?)?.0.as_ref()
    }
}

impl WellsAppView {
    pub fn open_in_editor(&mut self, path: Option<&str>) -> Result<String, String> {
        let target = match path {
            Some(path) => super::desktop_control::expand_home(path),
            None => self.review_target_dir()?,
        };
        let plan = plan_open_in_editor(&self.panels.review.options, Path::new(&target))?;
        launch(&plan, &self.panels.review.options)?;
        let message = format!(
            "Opened {} in {}",
            super::space_scope::display_folder(&target),
            plan.label
        );
        self.flash_git(&message);
        Ok(message)
    }

    fn open_editor_and_changes(
        &mut self,
        path: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let message = self.open_in_editor(path)?;
        if path.is_none() {
            self.show_git_changes(None, cx)?;
            self.force_review_refresh();
        }
        self.flash_git(&message);
        Ok(())
    }

    pub fn open_pull_request(&mut self) -> Result<(), String> {
        let repo = &self.panels.review.repo;
        let pr = match &repo.forge {
            Some(state) => state.pull_request().ok_or_else(|| state.summary())?,
            None if repo.forge_loading => return Err("PR/MR status is still loading".to_owned()),
            None => return Err("PR/MR status is not loaded: open Git (⌘⇧G) first".to_owned()),
        };
        let (url, reference) = (pr.url.clone(), pr.reference());
        let plan = plan_open_url(&self.panels.review.options, &url)?;
        launch(&plan, &self.panels.review.options)?;
        self.state.status_banner = Some(format!("Opened {reference} in the browser"));
        Ok(())
    }

    pub(super) fn run_review_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        let result = match action {
            ShortcutAction::GitOpenInEditor => {
                self.open_editor_and_changes(params.get("path").map(String::as_str), cx)
            }
            ShortcutAction::GitShowDiff => {
                self.show_git_changes(params.get("file").map(String::as_str), cx)
            }
            ShortcutAction::GitOpenPr => self.open_pull_request(),
            _ => return None,
        };
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("git", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    pub(super) fn dispatch_review_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_review_action(action) {
            return false;
        }
        if let Some(Err(err)) = self.run_review_action(action, &BTreeMap::new(), cx) {
            self.state.status_banner = Some(err);
        }
        true
    }

    pub(super) fn review_selection(&self) -> (Option<String>, Option<String>) {
        let branch = self.review_branch().map(BranchStatus::label);
        let review = self
            .panels
            .review
            .repo
            .forge
            .as_ref()
            .map(ForgeState::summary);
        (branch, review)
    }
}

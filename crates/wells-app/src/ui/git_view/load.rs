use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gpui::Context;

use super::super::WellsAppView;
use super::{
    Detail, DiffSelection, GitTarget, LogData, NotRepo, Snapshot, SpaceRepo, WORKBENCH_REFRESH,
};
use crate::review::{
    BranchRef, LOG_MAX, LOG_PAGE, LogScope, PatchSource, ReviewOptions, StashEntry, TagRef,
    WorkingStatus, git_query, is_not_a_repo_error, layout_graph, list_remotes, load_branches,
    load_commit_detail, load_compare_files, load_forge_state, load_in_progress, load_log,
    load_patch, load_stashes, load_status, load_tags, load_worktrees, parse_decorations, repo_root,
};

pub(in crate::ui) const WIP_ID: &str = "*wip*";

struct LoadRequest {
    dir: String,
    limit: usize,
    scope: LogScope,
    previous: Option<Arc<LogData>>,
    spaces: Vec<(String, String)>,
    target: GitTarget,
}

type Outcome = (Result<Snapshot, String>, Option<NotRepo>);

fn rev_ok(root: &Path, args: &[&str], options: &ReviewOptions) -> Option<String> {
    git_query(root, args, options, 64 * 1024)
        .ok()
        .map(|out| out.stdout_text().trim().to_owned())
}

fn fingerprint(
    request: &LoadRequest,
    status: &WorkingStatus,
    head: Option<&str>,
    refs: (&[BranchRef], &[TagRef]),
) -> String {
    let mut print = format!(
        "{:?}|{}|{}|{}",
        request.scope,
        request.limit,
        status.is_clean(),
        head.unwrap_or_default()
    );
    for branch in refs.0 {
        print.push_str(&format!("|{}={}", branch.name, branch.sha));
    }
    for tag in refs.1 {
        print.push_str(&format!("|t:{}={}", tag.name, tag.sha));
    }
    print
}

fn build_log(
    root: &Path,
    request: &LoadRequest,
    wip: bool,
    head: Option<&str>,
    options: &ReviewOptions,
) -> LogData {
    let page = load_log(root, request.limit, request.scope, options).unwrap_or_default();
    let head_parent: Vec<String> = head.map(str::to_owned).into_iter().collect();
    let wip_node = wip.then_some((WIP_ID, head_parent.as_slice()));
    let nodes = wip_node.into_iter().chain(
        page.commits
            .iter()
            .map(|c| (c.sha.as_str(), c.parents.as_slice())),
    );
    let graph = layout_graph(nodes, wip);
    let pills = page
        .commits
        .iter()
        .map(|c| parse_decorations(&c.refs))
        .collect();
    LogData {
        commits: page.commits,
        more: page.more,
        graph,
        pills,
        wip,
        fingerprint: String::new(),
    }
}

fn load_snapshot(request: &LoadRequest, options: &ReviewOptions) -> Result<Snapshot, String> {
    let root = repo_root(Path::new(&request.dir), options)?;
    let path = PathBuf::from(&root);
    let status = load_status(&path, options)?;
    let branches = load_branches(&path, options).unwrap_or_default();
    let tags = load_tags(&path, options).unwrap_or_default();
    let head = rev_ok(&path, &["rev-parse", "--verify", "-q", "HEAD"], options);
    let print = fingerprint(request, &status, head.as_deref(), (&branches, &tags));
    let log = match &request.previous {
        Some(previous) if previous.fingerprint == print => previous.clone(),
        _ => {
            let built = build_log(&path, request, !status.is_clean(), head.as_deref(), options);
            Arc::new(LogData {
                fingerprint: print,
                ..built
            })
        }
    };
    let pushed = [
        "for-each-ref",
        "--contains",
        "HEAD",
        "--count=1",
        "refs/remotes",
    ];
    Ok(Snapshot {
        head_pushed: rev_ok(&path, &pushed, options).is_some_and(|out| !out.is_empty()),
        head_has_parent: rev_ok(&path, &["rev-parse", "--verify", "-q", "HEAD~1"], options)
            .is_some(),
        stashes: load_stashes(&path, options).unwrap_or_default(),
        worktrees: load_worktrees(&path, options).unwrap_or_default(),
        remotes: list_remotes(&path, options).unwrap_or_default(),
        in_progress: load_in_progress(&path, options),
        root,
        status,
        branches,
        tags,
        log,
        head,
    })
}

fn find_space_repos(request: &LoadRequest, options: &ReviewOptions) -> Vec<SpaceRepo> {
    let mut repos: Vec<SpaceRepo> = Vec::new();
    for (space, dir) in &request.spaces {
        let Ok(root) = repo_root(Path::new(dir), options) else {
            continue;
        };
        if !repos.iter().any(|r| r.root == root) {
            repos.push(SpaceRepo {
                space: space.clone(),
                root,
            });
        }
    }
    repos
}

fn load_workbench(request: &LoadRequest, options: &ReviewOptions) -> Outcome {
    match load_snapshot(request, options) {
        Err(err) if is_not_a_repo_error(&err) => {
            let not_repo = NotRepo {
                target: request.target.clone(),
                repos: find_space_repos(request, options),
            };
            (Err(err), Some(not_repo))
        }
        other => (other, None),
    }
}

impl WellsAppView {
    fn space_folders(&self, exclude: &str) -> Vec<(String, String)> {
        self.state
            .layout
            .spaces
            .iter()
            .filter(|space| space.machine.is_none())
            .filter_map(|space| {
                let dir = super::super::desktop_control::expand_home(space.default_cwd.as_ref()?);
                (dir != exclude).then(|| (space.display_name(), dir))
            })
            .collect()
    }

    pub(in crate::ui) fn refresh_git_workbench(&mut self, force: bool, cx: &mut Context<Self>) {
        let target = self.git_view_resolve();
        let bench = &mut self.panels.workbench;
        let wanted = target.as_ref().ok().map(|t| t.dir.clone());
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
            self.reset_for_new_folder();
        }
        let bench = &mut self.panels.workbench;
        match target {
            Ok(target) => {
                bench.loading = true;
                self.spawn_snapshot_load(target, cx);
            }
            Err(err) => {
                bench.not_repo = None;
                bench.snapshot = Some(Err(err));
            }
        }
    }

    fn reset_for_new_folder(&mut self) {
        self.drop_git_pending();
        let bench = &mut self.panels.workbench;
        bench.autoselected = false;
        bench.diff = None;
        bench.detail = None;
        bench.report = None;
        bench.menu = None;
        bench.snapshot = None;
        bench.not_repo = None;
    }

    fn spawn_snapshot_load(&mut self, target: GitTarget, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        if bench.log_limit == 0 {
            bench.log_limit = LOG_PAGE;
        }
        let generation = bench.generation;
        let spaces = self.space_folders(&target.dir);
        let bench = &self.panels.workbench;
        let request = LoadRequest {
            dir: target.dir.clone(),
            target,
            limit: bench.log_limit,
            scope: bench.scope,
            previous: bench.snapshot().map(|s| s.log.clone()),
            spaces,
        };
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { load_workbench(&request, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_snapshot(generation, snapshot, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_snapshot(&mut self, generation: u64, outcome: Outcome, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        if bench.generation != generation {
            return;
        }
        let (snapshot, not_repo) = outcome;
        bench.loading = false;
        bench.snapshot = Some(snapshot);
        bench.not_repo = not_repo;
        if let Some(search) = bench.search.as_ref().map(|s| s.query.clone()) {
            self.update_git_search(&search);
        }
        let reload = self
            .panels
            .workbench
            .diff
            .as_ref()
            .map(|d| (d.source.clone(), d.path.clone()));
        let live = |s: &PatchSource| matches!(s, PatchSource::Unstaged | PatchSource::Staged);
        if let Some((source, path)) = reload.filter(|(s, _)| live(s)) {
            if self.git_diff_dropped(&source, &path) {
                self.close_git_diff();
            } else {
                self.open_git_diff(source, path, cx);
            }
        }
        self.refresh_git_forge(false, cx);
        self.autoselect_git_row(cx);
    }

    fn autoselect_git_row(&mut self, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        if bench.autoselected || bench.detail.is_some() {
            return;
        }
        let Some(snapshot) = bench.snapshot() else {
            return;
        };
        let row = if snapshot.log.wip {
            Some(0)
        } else {
            snapshot
                .head
                .as_deref()
                .and_then(|h| snapshot.log.row_of(h))
        };
        bench.autoselected = true;
        if let Some(row) = row {
            self.select_git_row(row, cx);
        }
    }

    pub(in crate::ui) fn reload_git_workbench(&mut self, cx: &mut Context<Self>) {
        self.panels.workbench.force_reload();
        self.refresh_git_workbench(true, cx);
    }

    pub(in crate::ui) fn load_more_log(&mut self, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        bench.log_limit = (bench.log_limit.max(LOG_PAGE) + LOG_PAGE).min(LOG_MAX);
        self.reload_git_workbench(cx);
    }

    pub(in crate::ui) fn set_git_scope(&mut self, scope: LogScope, cx: &mut Context<Self>) {
        if self.panels.workbench.scope != scope {
            self.panels.workbench.scope = scope;
            self.reload_git_workbench(cx);
        }
    }

    pub(in crate::ui) fn open_git_diff(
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
        bench.menu = None;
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

    pub(in crate::ui) fn close_git_diff(&mut self) {
        let bench = &mut self.panels.workbench;
        bench.diff = None;
        bench.diff_generation += 1;
    }
}

impl WellsAppView {
    fn detail_root(&mut self) -> Option<(String, u64)> {
        let bench = &mut self.panels.workbench;
        let root = bench.snapshot().map(|s| s.root.clone())?;
        bench.detail_generation += 1;
        bench.menu = None;
        Some((root, bench.detail_generation))
    }

    pub(in crate::ui) fn select_git_wip(&mut self) {
        let bench = &mut self.panels.workbench;
        bench.detail = Some(Detail::Wip);
        bench.detail_generation += 1;
        bench.menu = None;
    }

    pub(in crate::ui) fn select_git_commit(&mut self, sha: String, cx: &mut Context<Self>) {
        if self
            .panels
            .workbench
            .detail
            .as_ref()
            .and_then(Detail::commit_sha)
            == Some(&sha)
        {
            return;
        }
        let Some((root, generation)) = self.detail_root() else {
            return;
        };
        self.panels.workbench.detail = Some(Detail::Commit {
            sha: sha.clone(),
            detail: None,
        });
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let lookup = sha.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move { load_commit_detail(Path::new(&root), &lookup, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let bench = &mut view.panels.workbench;
                if bench.detail_generation == generation
                    && let Some(Detail::Commit { detail, .. }) = bench.detail.as_mut()
                {
                    *detail = Some(loaded);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn open_git_compare(&mut self, branch: String, cx: &mut Context<Self>) {
        let Some((root, generation)) = self.detail_root() else {
            return;
        };
        let current = self
            .panels
            .workbench
            .status()
            .map_or("HEAD".to_owned(), |s| s.branch.name().to_owned());
        let range = format!("HEAD...{branch}");
        self.panels.workbench.detail = Some(Detail::Compare {
            range: range.clone(),
            label: format!("{branch} compared with {current}"),
            files: None,
        });
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_compare_files(Path::new(&root), &range, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let bench = &mut view.panels.workbench;
                if bench.detail_generation == generation
                    && let Some(Detail::Compare { files, .. }) = bench.detail.as_mut()
                {
                    *files = Some(loaded);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn open_git_stash(&mut self, entry: StashEntry, cx: &mut Context<Self>) {
        let Some((root, generation)) = self.detail_root() else {
            return;
        };
        let sha = entry.sha.clone();
        self.panels.workbench.detail = Some(Detail::Stash { entry, files: None });
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    load_commit_detail(Path::new(&root), &sha, &options).map(|d| d.files)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let bench = &mut view.panels.workbench;
                if bench.detail_generation == generation
                    && let Some(Detail::Stash { files, .. }) = bench.detail.as_mut()
                {
                    *files = Some(loaded);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the PR/MR state for the checked-out branch when the repository or branch changes.
    pub(in crate::ui) fn refresh_git_forge(&mut self, force: bool, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        let Some(snapshot) = bench.snapshot() else {
            return;
        };
        let branch = snapshot.status.branch.clone();
        let key = format!("{}|{}", snapshot.root, branch.name());
        let root = snapshot.root.clone();
        if !force && bench.forge.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        bench.forge = Some((key.clone(), None));
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let state = cx
                .background_executor()
                .spawn(async move { load_forge_state(Path::new(&root), &branch, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some((current, slot)) = view.panels.workbench.forge.as_mut()
                    && *current == key
                {
                    *slot = Some(state);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

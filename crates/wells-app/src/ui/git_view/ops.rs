use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use gpui::Context;

use super::super::WellsAppView;
use super::{GitTab, Pending, Running};
use crate::keymap::ShortcutAction;
use crate::review::{
    CancelToken, Change, CommitRequest, FailureKind, GitOp, OpReport, StashVerb, build_pr_draft,
    build_push_preview, load_branch_status, repo_root, run_git_op, switch_args,
    validate_branch_name, validate_commit,
};

#[must_use]
pub(in crate::ui) const fn is_git_view_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::GitOpenView
            | ShortcutAction::GitStage
            | ShortcutAction::GitUnstage
            | ShortcutAction::GitDiscard
            | ShortcutAction::GitCommit
            | ShortcutAction::GitSwitchBranch
            | ShortcutAction::GitCreateBranch
            | ShortcutAction::GitDeleteBranch
            | ShortcutAction::GitStash
            | ShortcutAction::GitStashApply
            | ShortcutAction::GitStashPop
            | ShortcutAction::GitStashDrop
            | ShortcutAction::GitFetch
            | ShortcutAction::GitPull
            | ShortcutAction::GitPush
            | ShortcutAction::GitCreatePr
    )
}

impl Pending {
    pub(in crate::ui) fn op(&self) -> GitOp {
        match self {
            Self::Discard(changes) => GitOp::Discard(changes.clone()),
            Self::DeleteBranch { name, force } => GitOp::DeleteBranch {
                name: name.clone(),
                force: *force,
            },
            Self::DropStash(entry) => GitOp::Stash {
                verb: StashVerb::Drop,
                index: entry.index,
            },
            Self::Push(preview) => GitOp::Push(preview.clone()),
            Self::CreatePr(draft) => GitOp::CreatePr(draft.clone()),
        }
    }
}

fn run_in_dir(
    dir: &str,
    op: &GitOp,
    options: &crate::review::ReviewOptions,
    cancel: &CancelToken,
) -> OpReport {
    let root = match repo_root(Path::new(dir), options) {
        Ok(root) => root,
        Err(err) => return OpReport::failure(FailureKind::Failed, err, String::new()),
    };
    let root = Path::new(&root);
    let has_commits = load_branch_status(root, options).is_ok_and(|b| b.has_commits);
    run_git_op(root, op, has_commits, options, cancel)
}

impl WellsAppView {
    /// Starts `op` off the UI thread; operations that need a confirm go to the dialog instead.
    pub(in crate::ui) fn request_git_op(&mut self, op: GitOp, cx: &mut Context<Self>) {
        if op.needs_confirm() {
            self.state.status_banner = Some(format!("{} needs a Confirm click", op.label()));
            return;
        }
        if let Err(err) = self.start_git_op(op, cx) {
            self.state.status_banner = Some(err);
        }
    }

    pub(in crate::ui) fn start_git_op(
        &mut self,
        op: GitOp,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(running) = &self.panels.workbench.running {
            return Err(format!(
                "Wait for “{}” to finish or cancel it",
                running.label
            ));
        }
        let dir = self.git_view_target()?;
        let cancel = CancelToken::default();
        let label = op.label();
        self.panels.workbench.running = Some(Running {
            label: label.clone(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        self.panels.workbench.report = None;
        self.state.status_banner = Some(format!("{label}…"));
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let job = op.clone();
            let report = cx
                .background_executor()
                .spawn(async move { run_in_dir(&dir, &job, &options, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_git_op(&op, report, cx);
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    fn finish_git_op(&mut self, op: &GitOp, report: OpReport, cx: &mut Context<Self>) {
        let bench = &mut self.panels.workbench;
        bench.running = None;
        if report.ok {
            match op {
                GitOp::Commit(_) => {
                    bench.message.clear();
                    bench.amend = false;
                }
                GitOp::CreateBranch { .. } => {
                    bench.branch_name.clear();
                    bench.branch_start = None;
                }
                GitOp::StashPush { .. } => bench.stash_message.clear(),
                _ => {}
            }
        } else if let (GitOp::DeleteBranch { name, force: false }, Some(FailureKind::NotMerged)) =
            (op, report.kind)
        {
            bench.pending = Some(Pending::DeleteBranch {
                name: name.clone(),
                force: true,
            });
        }
        self.state.status_banner = Some(report.message.clone());
        self.panels.workbench.report = Some(report);
        self.force_review_refresh();
        self.reload_git_workbench(cx);
    }

    pub(in crate::ui) fn cancel_git_op(&mut self) {
        if let Some(running) = &self.panels.workbench.running {
            running.cancel.cancel();
            self.state.status_banner = Some(format!("Cancelling {}…", running.label));
        }
    }

    pub(in crate::ui) fn ask_git_confirm(&mut self, pending: Pending) {
        let bench = &mut self.panels.workbench;
        bench.focus = matches!(pending, Pending::CreatePr(_)).then_some(super::GitField::PrTitle);
        bench.pending = Some(pending);
    }

    /// Runs the confirmed operation. Only an in-app click reaches this.
    pub(in crate::ui) fn confirm_git_pending(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.panels.workbench.pending.clone() else {
            return;
        };
        let op = pending.op();
        if let GitOp::CreatePr(draft) = &op
            && let Err(err) = draft.validate()
        {
            self.state.status_banner = Some(err);
            return;
        }
        match self.start_git_op(op, cx) {
            Ok(()) => {
                self.panels.workbench.pending = None;
                self.panels.workbench.focus = None;
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn dismiss_git_pending(&mut self) {
        let bench = &mut self.panels.workbench;
        bench.pending = None;
        bench.focus = None;
    }

    pub(in crate::ui) fn prepare_push(&mut self, cx: &mut Context<Self>) {
        self.prepare_remote_write("push", cx);
    }

    pub(in crate::ui) fn prepare_pull_request(&mut self, cx: &mut Context<Self>) {
        self.prepare_remote_write("pr", cx);
    }

    fn prepare_remote_write(&mut self, what: &'static str, cx: &mut Context<Self>) {
        let dir = match self.git_view_target() {
            Ok(dir) => dir,
            Err(err) => {
                self.state.status_banner = Some(err);
                return;
            }
        };
        self.panels.workbench.preparing = Some(what);
        self.panels.workbench.pending = None;
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { build_remote_write(&dir, what, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.panels.workbench.preparing = None;
                match prepared {
                    Ok(pending) => view.ask_git_confirm(pending),
                    Err(err) => {
                        view.panels.workbench.report = Some(OpReport::failure(
                            FailureKind::Failed,
                            err.clone(),
                            String::new(),
                        ));
                        view.state.status_banner = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn commit_from_box(&mut self, cx: &mut Context<Self>) {
        let bench = &self.panels.workbench;
        let request = CommitRequest {
            message: bench.message.clone(),
            amend: bench.amend,
        };
        let has_staged = bench.status().is_none_or(|s| !s.staged.is_empty());
        if let Err(err) = validate_commit(&request, has_staged) {
            self.panels.workbench.report = Some(OpReport::failure(
                FailureKind::NothingToCommit,
                err.clone(),
                String::new(),
            ));
            self.state.status_banner = Some(err);
            return;
        }
        self.request_git_op(GitOp::Commit(request), cx);
    }

    pub(in crate::ui) fn create_branch_from_box(&mut self, cx: &mut Context<Self>) {
        let bench = &self.panels.workbench;
        match validate_branch_name(&bench.branch_name) {
            Ok(name) => {
                let start = bench.branch_start.clone();
                self.request_git_op(GitOp::CreateBranch { name, start }, cx);
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn stash_from_box(&mut self, cx: &mut Context<Self>) {
        let message = self.panels.workbench.stash_message.clone();
        self.request_git_op(GitOp::StashPush { message }, cx);
    }

    pub(in crate::ui) fn switch_to_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        let refs = self
            .panels
            .workbench
            .snapshot()
            .map(|s| s.branches.clone())
            .unwrap_or_default();
        let args = refs.iter().find(|b| b.name == name).map_or_else(
            || vec!["switch".to_owned(), name.to_owned()],
            |b| switch_args(b, &refs),
        );
        self.request_git_op(
            GitOp::Switch {
                args,
                label: name.to_owned(),
            },
            cx,
        );
    }

    fn unstaged_changes(&self, file: Option<&str>) -> Result<Vec<Change>, String> {
        let status = self
            .panels
            .workbench
            .status()
            .ok_or("The Git view is still loading; retry in a moment")?;
        let changes: Vec<Change> = status
            .unstaged
            .iter()
            .filter(|c| file.is_none_or(|f| c.path == f))
            .cloned()
            .collect();
        if changes.is_empty() {
            return Err(
                file.map_or("There are no unstaged changes".to_owned(), |f| {
                    format!("{f} has no unstaged changes")
                }),
            );
        }
        Ok(changes)
    }

    pub(in crate::ui) fn ask_discard(&mut self, file: Option<&str>) -> Result<(), String> {
        let changes = self.unstaged_changes(file)?;
        self.ask_git_confirm(Pending::Discard(changes));
        Ok(())
    }
}

fn build_remote_write(
    dir: &str,
    what: &str,
    options: &crate::review::ReviewOptions,
) -> Result<Pending, String> {
    let root = repo_root(Path::new(dir), options)?;
    let root = Path::new(&root);
    let branch = load_branch_status(root, options)?;
    if what == "push" {
        build_push_preview(root, &branch, options).map(Pending::Push)
    } else {
        build_pr_draft(root, &branch, options).map(Pending::CreatePr)
    }
}

fn index_param(params: &BTreeMap<String, String>) -> usize {
    params
        .get("index")
        .and_then(|i| i.parse().ok())
        .unwrap_or(0)
}

impl WellsAppView {
    pub(in crate::ui) fn run_git_view_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        if !is_git_view_action(action) {
            return None;
        }
        if !self.git_view_open() {
            self.open_git_view();
        }
        self.refresh_git_workbench(false, cx);
        let file = params.get("file").map(String::as_str);
        let result = self.dispatch_git_view_action(action, params, file, cx);
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("git", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    fn dispatch_git_view_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        file: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let op = match action {
            ShortcutAction::GitOpenView => return Ok(()),
            ShortcutAction::GitStage => {
                file.map_or(GitOp::StageAll, |f| GitOp::Stage(vec![f.into()]))
            }
            ShortcutAction::GitUnstage => {
                file.map_or(GitOp::UnstageAll, |f| GitOp::Unstage(vec![f.into()]))
            }
            ShortcutAction::GitDiscard => return self.ask_discard(file),
            ShortcutAction::GitCommit => return self.commit_action(params, cx),
            ShortcutAction::GitSwitchBranch => {
                let branch = params.get("branch").cloned().unwrap_or_default();
                self.switch_to_branch(&branch, cx);
                return Ok(());
            }
            ShortcutAction::GitCreateBranch => GitOp::CreateBranch {
                name: validate_branch_name(params.get("name").map_or("", String::as_str))?,
                start: params.get("start").cloned(),
            },
            ShortcutAction::GitDeleteBranch => {
                let name = params.get("name").cloned().unwrap_or_default();
                self.panels.workbench.tab = GitTab::Branches;
                self.ask_git_confirm(Pending::DeleteBranch { name, force: false });
                return Ok(());
            }
            other => return self.dispatch_stash_or_remote(other, params, cx),
        };
        self.start_git_op(op, cx)
    }

    fn dispatch_stash_or_remote(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let index = index_param(params);
        let op = match action {
            ShortcutAction::GitStash => GitOp::StashPush {
                message: params.get("message").cloned().unwrap_or_default(),
            },
            ShortcutAction::GitStashApply => GitOp::Stash {
                verb: StashVerb::Apply,
                index,
            },
            ShortcutAction::GitStashPop => GitOp::Stash {
                verb: StashVerb::Pop,
                index,
            },
            ShortcutAction::GitStashDrop => {
                return self.ask_drop_stash(index);
            }
            ShortcutAction::GitFetch => GitOp::Fetch,
            ShortcutAction::GitPull => GitOp::Pull,
            ShortcutAction::GitPush => {
                self.prepare_push(cx);
                self.state.status_banner =
                    Some("Review the push in Wells and click Confirm to push".to_owned());
                return Ok(());
            }
            _ => {
                self.prepare_pull_request(cx);
                self.state.status_banner =
                    Some("Review the pull request in Wells and click Create to send it".to_owned());
                return Ok(());
            }
        };
        self.start_git_op(op, cx)
    }

    pub(in crate::ui) fn dispatch_git_view_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if action == ShortcutAction::GitOpenView {
            self.toggle_git_view();
            return true;
        }
        if let Some(Err(err)) = self.run_git_view_action(action, &BTreeMap::new(), cx) {
            self.state.status_banner = Some(err);
        }
        true
    }

    fn ask_drop_stash(&mut self, index: usize) -> Result<(), String> {
        let entry = self
            .panels
            .workbench
            .snapshot()
            .and_then(|s| s.stashes.iter().find(|e| e.index == index).cloned())
            .unwrap_or_else(|| crate::review::StashEntry {
                index,
                name: format!("stash@{{{index}}}"),
                message: String::new(),
            });
        self.panels.workbench.tab = GitTab::Stashes;
        self.ask_git_confirm(Pending::DropStash(entry));
        Ok(())
    }

    fn commit_action(
        &mut self,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let bench = &mut self.panels.workbench;
        if let Some(message) = params.get("message") {
            bench.message.clone_from(message);
        }
        bench.amend = params.get("amend").is_some_and(|a| a == "true");
        let request = CommitRequest {
            message: bench.message.clone(),
            amend: bench.amend,
        };
        let has_staged = bench.status().is_none_or(|s| !s.staged.is_empty());
        validate_commit(&request, has_staged)?;
        self.start_git_op(GitOp::Commit(request), cx)
    }
}

use std::path::Path;
use std::time::Instant;

use gpui::Context;

use super::super::WellsAppView;
use super::{GitField, Pending, Running};
use crate::review::{
    CancelToken, Change, CommitRequest, FailureKind, GitOp, OpReport, ReviewOptions, StashVerb,
    build_branch_push_preview, build_pr_draft, build_push_preview, load_branch_status, repo_root,
    run_git_op, switch_args, validate_commit,
};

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
            Self::Op { op, .. } => op.clone(),
        }
    }

    /// The pending dialog an operation that needs a confirm opens.
    pub(in crate::ui) fn for_op(op: GitOp) -> Self {
        match op {
            GitOp::Discard(changes) => Self::Discard(changes),
            GitOp::DeleteBranch { name, force } => Self::DeleteBranch { name, force },
            GitOp::Push(preview) => Self::Push(preview),
            GitOp::CreatePr(draft) => Self::CreatePr(draft),
            op => Self::Op { op, armed: false },
        }
    }

    fn needs_arming(&self) -> bool {
        matches!(self, Self::Op { op: GitOp::History(h), armed: false } if h.needs_second_confirm())
    }
}

fn run_in_dir(dir: &str, op: &GitOp, options: &ReviewOptions, cancel: &CancelToken) -> OpReport {
    let root = match repo_root(Path::new(dir), options) {
        Ok(root) => root,
        Err(err) => return OpReport::failure(FailureKind::Failed, err, String::new()),
    };
    let root = Path::new(&root);
    let has_commits = load_branch_status(root, options).is_ok_and(|b| b.has_commits);
    run_git_op(root, op, has_commits, options, cancel)
}

impl WellsAppView {
    /// Starts `op` off the UI thread; operations that need a confirm open the dialog instead.
    pub(in crate::ui) fn request_git_op(&mut self, op: GitOp, cx: &mut Context<Self>) {
        if op.needs_confirm() {
            self.ask_git_confirm(Pending::for_op(op));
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
        let bench = &mut self.panels.workbench;
        bench.running = Some(Running {
            label: label.clone(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        bench.report = None;
        bench.menu = None;
        bench.pull_menu = None;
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
            if let GitOp::Commit(_) = op {
                bench.summary.clear();
                bench.description.clear();
                bench.amend = false;
                bench.detail = None;
                bench.autoselected = false;
            }
        } else if let (GitOp::DeleteBranch { name, force: false }, Some(FailureKind::NotMerged)) =
            (op, report.kind)
        {
            bench.pending = Some(Pending::DeleteBranch {
                name: name.clone(),
                force: true,
            });
        }
        if report.ok {
            self.flash_git(&report.message);
        } else {
            self.state.status_banner = Some(report.message.clone());
        }
        self.panels.workbench.report = Some(report);
        self.force_review_refresh();
        self.reload_git_workbench(cx);
        if matches!(op, GitOp::Push(_) | GitOp::CreatePr(_)) {
            self.panels.workbench.forge = None;
        }
    }

    pub(in crate::ui) fn cancel_git_op(&mut self) {
        if let Some(running) = &self.panels.workbench.running {
            running.cancel.cancel();
            self.state.status_banner = Some(format!("Cancelling {}…", running.label));
        }
    }

    pub(in crate::ui) fn ask_git_confirm(&mut self, pending: Pending) {
        let bench = &mut self.panels.workbench;
        bench.focus = matches!(pending, Pending::CreatePr(_)).then_some(GitField::PrTitle);
        bench.menu = None;
        bench.pull_menu = None;
        self.show_confirm_hint(&pending);
        self.panels.workbench.pending = Some(pending);
    }

    /// Runs the confirmed operation. Only an in-app click reaches this; a hard reset needs a
    /// second click.
    pub(in crate::ui) fn confirm_git_pending(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.panels.workbench.pending.clone() else {
            return;
        };
        if pending.needs_arming() {
            self.panels.workbench.pending = Some(Pending::Op {
                op: pending.op(),
                armed: true,
            });
            return;
        }
        let op = pending.op();
        if let GitOp::CreatePr(draft) = &op
            && let Err(err) = draft.validate()
        {
            self.state.status_banner = Some(err);
            return;
        }
        match self.start_git_op(op, cx) {
            Ok(()) => {
                self.drop_git_pending();
                self.panels.workbench.focus = None;
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn dismiss_git_pending(&mut self) {
        self.drop_git_pending();
        self.panels.workbench.focus = None;
    }

    pub(in crate::ui) fn prepare_push(&mut self, cx: &mut Context<Self>) {
        self.prepare_remote_write(RemoteWrite::Push, cx);
    }

    pub(in crate::ui) fn prepare_branch_push(
        &mut self,
        name: String,
        upstream: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.prepare_remote_write(RemoteWrite::Branch(name, upstream), cx);
    }

    pub(in crate::ui) fn prepare_pull_request(&mut self, cx: &mut Context<Self>) {
        self.prepare_remote_write(RemoteWrite::PullRequest, cx);
    }

    fn prepare_remote_write(&mut self, what: RemoteWrite, cx: &mut Context<Self>) {
        let dir = match self.git_view_target() {
            Ok(dir) => dir,
            Err(err) => {
                self.state.status_banner = Some(err);
                return;
            }
        };
        self.drop_git_pending();
        let bench = &mut self.panels.workbench;
        bench.preparing = Some(what.noun());
        bench.menu = None;
        let options = self.panels.review.options.clone();
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { build_remote_write(&dir, &what, &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.panels.workbench.preparing = None;
                match prepared {
                    Ok(pending) => view.ask_git_confirm(pending),
                    Err(err) => view.show_git_failure(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn show_git_failure(&mut self, err: String) {
        self.panels.workbench.report = Some(OpReport::failure(
            FailureKind::Failed,
            err.clone(),
            String::new(),
        ));
        self.state.status_banner = Some(err);
    }

    pub(in crate::ui) fn commit_from_box(&mut self, cx: &mut Context<Self>) {
        let bench = &self.panels.workbench;
        let request = CommitRequest {
            message: bench.message(),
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

enum RemoteWrite {
    Push,
    Branch(String, Option<String>),
    PullRequest,
}

impl RemoteWrite {
    const fn noun(&self) -> &'static str {
        match self {
            Self::Push | Self::Branch(..) => "push",
            Self::PullRequest => "pr",
        }
    }
}

fn build_remote_write(
    dir: &str,
    what: &RemoteWrite,
    options: &ReviewOptions,
) -> Result<Pending, String> {
    let root = repo_root(Path::new(dir), options)?;
    let root = Path::new(&root);
    if let RemoteWrite::Branch(name, upstream) = what {
        return build_branch_push_preview(root, name, upstream.as_deref(), options)
            .map(Pending::Push);
    }
    let branch = load_branch_status(root, options)?;
    match what {
        RemoteWrite::PullRequest => build_pr_draft(root, &branch, options).map(Pending::CreatePr),
        _ => build_push_preview(root, &branch, options).map(Pending::Push),
    }
}
